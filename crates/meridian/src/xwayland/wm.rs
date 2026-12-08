//! The window manager of Xwayland's windows, on a thread of its own: it
//! holds the X connection and makes every request that waits for a reply,
//! so the compositor's loop never waits on the X server, which may itself
//! be waiting on the compositor. The loop hears what the server said as
//! [`WmEvent`], decoded, and asks for changes as [`Asked`].

mod atoms;
mod dnd;
mod properties;
mod selection;
mod settings;
mod windows;

use std::{
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, mpsc},
    thread,
};

use calloop::channel;
use rustix::event::{EventfdFlags, PollFd, PollFlags};
use tracing::{debug, warn};
use x11rb::{
    connection::Connection,
    errors::{ConnectionError, ReplyError, ReplyOrIdError},
    protocol::{
        Event,
        composite::{ConnectionExt as _, Redirect},
        xfixes::{ClientDisconnectFlags, ConnectionExt as _},
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
            PropMode, Screen, Window as XWindow, WindowClass,
        },
    },
    rust_connection::{DefaultStream, RustConnection},
    wrapper::ConnectionExt as _,
};

use self::{atoms::Atoms, dnd::Dnd, selection::Selections, settings::XSettings, windows::Windows};
pub use self::{
    dnd::DragAction,
    properties::{Extents, Properties, WindowType},
    selection::Selection,
    settings::Setting,
};
use crate::control::Image;

/// A rectangle in the X server's coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

bitflags::bitflags! {
    /// The `_NET_WM_STATE`s of a window the manager knows.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct States: u8 {
        const MAXIMIZED = 1;
        const FULLSCREEN = 1 << 1;
        const HIDDEN = 1 << 2;
        const FOCUSED = 1 << 3;
        const MODAL = 1 << 4;
        const DEMANDS_ATTENTION = 1 << 5;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Remove,
    Add,
    Toggle,
}

/// The edge or corner of a window a client asks to be resized from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

/// What the X server said, as the loop takes it.
#[derive(Debug)]
pub enum WmEvent {
    Created {
        window: XWindow,
        override_redirect: bool,
        geometry: Geometry,
        properties: Box<Properties>,
    },
    /// A client asks for its window to be shown, in the states it set
    /// itself while it was not.
    MapRequest {
        window: XWindow,
        states: States,
    },
    /// A menu or tooltip shown.
    OverrideMapped(XWindow),
    Unmapped(XWindow),
    Destroyed(XWindow),
    /// A client asks for its shown window to be placed so.
    ConfigureRequest {
        window: XWindow,
        x: Option<i32>,
        y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
    },
    /// A window the loop does not place, a menu or one not shown, is now
    /// at `geometry`.
    Placed {
        window: XWindow,
        geometry: Geometry,
    },
    Properties {
        window: XWindow,
        properties: Box<Properties>,
    },
    /// A client asks for the states within `mask` to be those in
    /// `states`.
    StateRequest {
        window: XWindow,
        states: States,
        mask: States,
    },
    /// A client asks for its window to be minimized.
    Minimize(XWindow),
    /// A client asks for its window to be moved, or resized from `edge`,
    /// while the pointer is held.
    MoveResize {
        window: XWindow,
        edge: Option<Edge>,
    },
    /// A client asks for its window to be given the focus, saying which
    /// of its windows has it.
    Activate {
        window: XWindow,
        active: Option<XWindow>,
    },
    /// The serial a window's surface is matched by on the Wayland side.
    SurfaceSerial {
        window: XWindow,
        serial: u64,
    },
    Icon(XWindow, Option<Image>),
    /// The process of a window's client, as the server knows it.
    Pid(XWindow, i32),
    /// An X11 client owns a selection now, offering these types.
    Offered(Selection, Vec<String>),
    /// No X11 client owns a selection any more.
    Cleared(Selection),
    /// An X11 client reads a selection the loop owns: what of it goes
    /// into `fd`.
    Wanted {
        selection: Selection,
        mime_type: String,
        fd: OwnedFd,
    },
    /// An X11 client began a drag, owning `XdndSelection`.
    DragStarted,
    /// No X11 client owns `XdndSelection` any more: its drag is over.
    DragGone,
    /// An X11 drag came over Wayland apps, offering these types and
    /// actions.
    DragOffered {
        mime_types: Vec<String>,
        actions: Vec<DragAction>,
    },
    /// The X11 drag over Wayland apps offers these actions now.
    DragActions(Vec<DragAction>),
    /// The X11 window a Wayland drag is offered to takes it, with this
    /// action, or does not.
    DragStatus {
        accepted: bool,
        action: Option<DragAction>,
    },
    /// The X11 window a Wayland drag was dropped on is done with it.
    DragFinished {
        accepted: bool,
        action: Option<DragAction>,
    },
    /// The X11 window a Wayland drag is offered to reads it: what of it
    /// goes into `fd`.
    DragWanted {
        mime_type: String,
        fd: OwnedFd,
    },
    /// The server is gone.
    Gone,
}

/// What the loop asks of the X server.
#[derive(Debug)]
pub enum Asked {
    Configure {
        window: XWindow,
        geometry: Geometry,
    },
    Map(XWindow),
    /// Sets the states within `mask` to those in `states`.
    States {
        window: XWindow,
        states: States,
        mask: States,
    },
    /// Gives the keyboard to `window` and raises it, or to none.
    Focus(Option<XWindow>),
    Close(XWindow),
    /// The root window's cursor, in premultiplied ARGB.
    Cursor {
        pixels: Vec<u8>,
        width: u16,
        height: u16,
        hotspot: (u16, u16),
    },
    Settings(Vec<(String, Setting)>),
    /// Offers `mime_types` on a selection for the loop, or lets go of it.
    Own {
        selection: Selection,
        mime_types: Option<Vec<String>>,
    },
    /// Reads a selection an X11 client owns into `fd`.
    Read {
        selection: Selection,
        mime_type: String,
        fd: OwnedFd,
    },
    /// Offers a Wayland drag to `window` as it comes over it, at a point of
    /// the X11 screen, proposing `action`.
    DragEnter {
        window: XWindow,
        mime_types: Vec<String>,
        position: (i16, i16),
        action: Option<DragAction>,
    },
    DragMotion {
        position: (i16, i16),
        action: Option<DragAction>,
    },
    DragLeave,
    DragDrop,
    /// Shows the window an X11 drag finds over Wayland apps, or hides it
    /// while the drag is over X11 windows.
    ShowDrop(bool),
    /// What the Wayland side takes of the X11 drag over it: an action, or
    /// none.
    DropStatus(Option<DragAction>),
    /// The Wayland side is done with the X11 drag dropped on it, having
    /// taken it with an action, or not at all.
    DropDone(Option<DragAction>),
    /// Reads the data of the X11 drag over Wayland apps into `fd`.
    ReadDrag {
        mime_type: String,
        fd: OwnedFd,
    },
}

/// The loop's end of the window manager.
pub struct Link {
    asked: mpsc::Sender<Asked>,
    wake: Arc<OwnedFd>,
}

impl Link {
    pub fn ask(&self, asked: Asked) {
        if self.asked.send(asked).is_ok() {
            wake(&self.wake);
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        wake(&self.wake);
    }
}

fn wake(fd: &OwnedFd) {
    let _ = rustix::io::write(fd, &1_u64.to_ne_bytes());
}

/// Starts managing the windows of the server at the other end of `stream`,
/// doing what is asked `first` before it lets the server take clients, and
/// telling `heard` what it says, [`WmEvent::Gone`] last.
pub fn start(
    stream: UnixStream,
    first: Vec<Asked>,
    heard: channel::Sender<WmEvent>,
) -> std::io::Result<Link> {
    let wake = Arc::new(rustix::event::eventfd(
        0,
        EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
    )?);
    let (asked, questions) = mpsc::channel();
    let thread_wake = Arc::clone(&wake);
    thread::Builder::new()
        .name("x11-wm".to_owned())
        .spawn(move || {
            let begun = Wm::new(stream, heard.clone(), questions, thread_wake)
                .and_then(|mut wm| wm.begin(first).map(|()| wm));
            match begun {
                Ok(wm) => wm.run(),
                Err(error) => warn!("no X11 window manager: {error}"),
            }
            let _ = heard.send(WmEvent::Gone);
        })?;
    Ok(Link { asked, wake })
}

#[derive(Debug, thiserror::Error)]
enum WmError {
    #[error(transparent)]
    Connect(#[from] x11rb::errors::ConnectError),
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error(transparent)]
    ReplyOrId(#[from] ReplyOrIdError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

enum Failed {
    Gone(ConnectionError),
    Refused(String),
}

impl From<ConnectionError> for Failed {
    fn from(error: ConnectionError) -> Self {
        match error {
            ConnectionError::IoError(_) | ConnectionError::UnknownError => Self::Gone(error),
            error => Self::Refused(error.to_string()),
        }
    }
}

impl From<ReplyError> for Failed {
    fn from(error: ReplyError) -> Self {
        match error {
            ReplyError::ConnectionError(error) => error.into(),
            ReplyError::X11Error(error) => Self::Refused(format!("{error:?}")),
        }
    }
}

impl From<ReplyOrIdError> for Failed {
    fn from(error: ReplyOrIdError) -> Self {
        match error {
            ReplyOrIdError::ConnectionError(error) => error.into(),
            ReplyOrIdError::X11Error(error) => Self::Refused(format!("{error:?}")),
            ReplyOrIdError::IdsExhausted => Self::Refused("no X ids left".to_owned()),
        }
    }
}

type Handled = Result<(), Failed>;

fn settle(handled: Handled) -> Result<(), WmError> {
    match handled {
        Ok(()) => Ok(()),
        Err(Failed::Gone(error)) => Err(error.into()),
        Err(Failed::Refused(error)) => {
            debug!("an X11 request was not made: {error}");
            Ok(())
        }
    }
}

struct Wm {
    conn: RustConnection,
    atoms: Atoms,
    screen: Screen,
    own: XWindow,
    windows: Windows,
    selections: Selections,
    dnd: Dnd,
    settings: XSettings,
    heard: channel::Sender<WmEvent>,
    questions: mpsc::Receiver<Asked>,
    wake: Arc<OwnedFd>,
    caused: Vec<u64>,
}

impl Wm {
    fn new(
        stream: UnixStream,
        heard: channel::Sender<WmEvent>,
        questions: mpsc::Receiver<Asked>,
        wake: Arc<OwnedFd>,
    ) -> Result<Self, WmError> {
        let (stream, _) = DefaultStream::from_unix_stream(stream)?;
        let conn = RustConnection::connect_to_stream(stream, 0)?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let screen = conn.setup().roots[0].clone();
        let root = screen.root;
        conn.composite_query_version(0, 4)?.reply()?;
        // Xwayland ends once only clients marked so are left, the manager
        // among them, or it would be kept running for none.
        if conn.xfixes_query_version(6, 0)?.reply()?.major_version >= 6 {
            conn.xfixes_set_client_disconnect_mode(ClientDisconnectFlags::TERMINATE)?;
        }
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(
                EventMask::SUBSTRUCTURE_REDIRECT
                    | EventMask::SUBSTRUCTURE_NOTIFY
                    | EventMask::PROPERTY_CHANGE
                    | EventMask::FOCUS_CHANGE,
            ),
        )?
        .check()?;
        let own = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            own,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            own,
            atoms._NET_SUPPORTING_WM_CHECK,
            AtomEnum::WINDOW,
            &[own],
        )?;
        conn.change_property8(
            PropMode::REPLACE,
            own,
            atoms._NET_WM_NAME,
            atoms.UTF8_STRING,
            b"Meridian",
        )?;
        // A compositing window manager redirects windows for their surfaces.
        conn.composite_redirect_subwindows(root, Redirect::MANUAL)?;
        advertise(&conn, &atoms, root, own)?;
        let selections = Selections::new(&conn, &screen, &atoms)?;
        let dnd = Dnd::new(&conn, &screen, &atoms)?;
        let settings = XSettings::new(&conn, &screen, &atoms)?;
        conn.flush()?;
        Ok(Self {
            conn,
            atoms,
            screen,
            own,
            windows: Windows::default(),
            selections,
            dnd,
            settings,
            heard,
            questions,
            wake,
            caused: Vec::new(),
        })
    }

    /// Does what is asked `first`, then says a window manager runs. Xwayland
    /// takes no clients until one owns `WM_S0`, so the look and settings
    /// asked first are there for a client already waiting to connect.
    fn begin(&mut self, first: Vec<Asked>) -> Result<(), WmError> {
        for asked in first {
            let handled = self.apply(asked);
            settle(handled)?;
        }
        let (conn, own) = (&self.conn, self.own);
        conn.set_selection_owner(own, self.atoms.WM_S0, x11rb::CURRENT_TIME)?;
        conn.set_selection_owner(own, self.atoms._NET_WM_CM_S0, x11rb::CURRENT_TIME)?;
        conn.flush()?;
        Ok(())
    }

    fn run(mut self) {
        loop {
            match self.turn() {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    debug!("the X11 window manager stops: {error}");
                    return;
                }
            }
        }
    }

    fn turn(&mut self) -> Result<bool, WmError> {
        while let Some((event, sequence)) = self.conn.poll_for_event_with_sequence()? {
            let handled = self.handle(event, sequence);
            settle(handled)?;
        }
        loop {
            match self.questions.try_recv() {
                Ok(asked) => {
                    let handled = self.apply(asked);
                    settle(handled)?;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Ok(false),
            }
        }
        let pumped = self.selections.pump(&self.conn, &self.atoms, &self.windows);
        settle(pumped)?;
        self.release_requestors()?;
        self.conn.flush()?;
        // Replies waited for above may have brought events along, queued
        // already, which poll would not wake for.
        if let Some((event, sequence)) = self.conn.poll_for_event_with_sequence()? {
            let handled = self.handle(event, sequence);
            settle(handled)?;
            return Ok(true);
        }
        self.wait()?;
        Ok(true)
    }

    fn wait(&self) -> Result<(), WmError> {
        let transfers = self.selections.waiting();
        let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(2 + transfers.len());
        fds.push(PollFd::new(self.conn.stream(), PollFlags::IN));
        fds.push(PollFd::new(&*self.wake, PollFlags::IN));
        fds.extend(
            transfers
                .into_iter()
                .map(|(fd, flags)| PollFd::from_borrowed_fd(fd, flags)),
        );
        loop {
            match rustix::event::poll(&mut fds, None) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(std::io::Error::from(error).into()),
            }
        }
        let mut count = [0; 8];
        let _ = rustix::io::read(self.wake.as_fd(), &mut count);
        Ok(())
    }

    fn tell(&self, heard: WmEvent) {
        let _ = self.heard.send(heard);
    }

    fn tell_some(&self, heard: Option<WmEvent>) {
        if let Some(heard) = heard {
            self.tell(heard);
        }
    }

    fn handle(&mut self, event: Event, sequence: u64) -> Handled {
        // Sequence numbers only grow, so anything older is done with.
        self.caused.retain(|&caused| caused >= sequence);
        if self.caused.contains(&sequence) && !matches!(event, Event::Error(_)) {
            return Ok(());
        }
        match event {
            Event::CreateNotify(event) => self.created(&event),
            Event::MapRequest(event) => self.map_requested(event.window),
            Event::MapNotify(event) => self.mapped(&event),
            Event::ConfigureRequest(event) => self.configure_requested(&event),
            Event::ConfigureNotify(event) => {
                self.configured(&event);
                Ok(())
            }
            Event::UnmapNotify(event) => self.unmapped(event.window, event.event),
            Event::DestroyNotify(event) => self.destroyed(event.window),
            Event::PropertyNotify(event) => self.property_changed(&event),
            Event::ClientMessage(event)
                if event.window == self.selections.drag_window() || self.dnd.owns(event.window) =>
            {
                let mut heard = Vec::new();
                self.dnd.client_message(
                    &self.conn,
                    &self.atoms,
                    &self.screen,
                    &mut self.selections,
                    &event,
                    &mut |told| heard.push(told),
                )?;
                for told in heard {
                    self.tell(told);
                }
                Ok(())
            }
            Event::ClientMessage(event) => {
                self.client_message(&event);
                Ok(())
            }
            Event::FocusIn(event) => self.focused_in(&event),
            Event::FocusOut(event) => self.focused_out(&event),
            Event::XfixesSelectionNotify(event) => {
                let heard = self
                    .selections
                    .owner_changed(&self.conn, &self.atoms, &event)?;
                if matches!(heard, Some(WmEvent::DragStarted | WmEvent::DragGone)) {
                    self.dnd.started();
                }
                self.tell_some(heard);
                Ok(())
            }
            Event::SelectionNotify(event) => {
                let heard = self.selections.notified(&self.conn, &self.atoms, &event)?;
                self.tell_some(heard);
                Ok(())
            }
            Event::SelectionRequest(event) => {
                let heard = self.selections.requested(
                    &self.conn,
                    &self.atoms,
                    &event,
                    self.windows.focused.is_some(),
                )?;
                self.tell_some(heard);
                Ok(())
            }
            Event::Error(error) => {
                debug!("X11 error: {error:?}");
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn apply(&mut self, asked: Asked) -> Handled {
        match asked {
            Asked::Configure { window, geometry } => self.configure(window, geometry),
            Asked::Map(window) => self.map(window),
            Asked::States {
                window,
                states,
                mask,
            } => self.set_states(window, states, mask),
            Asked::Focus(window) => self.focus(window),
            Asked::Close(window) => self.close(window),
            Asked::Cursor {
                pixels,
                width,
                height,
                hotspot,
            } => self.set_cursor(&pixels, width, height, hotspot),
            Asked::Settings(settings) => self.settings.set(&self.conn, &self.atoms, settings),
            Asked::Own {
                selection,
                mime_types,
            } => self
                .selections
                .own(&self.conn, &self.atoms, selection, mime_types),
            Asked::Read {
                selection,
                mime_type,
                fd,
            } => self.selections.read(
                &self.conn,
                &self.atoms,
                &self.screen,
                selection,
                &mime_type,
                fd,
            ),
            Asked::DragEnter {
                window,
                mime_types,
                position,
                action,
            } => self.dnd.enter(
                &self.conn,
                &self.atoms,
                &mut self.selections,
                window,
                &mime_types,
                position,
                action,
            ),
            Asked::DragMotion { position, action } => {
                self.dnd
                    .moved(&self.conn, &self.atoms, &self.selections, position, action)
            }
            Asked::DragLeave => self.dnd.leave(&self.conn, &self.atoms, &self.selections),
            Asked::DragDrop => self.dnd.drop(&self.conn, &self.atoms, &self.selections),
            Asked::ShowDrop(shown) => self.dnd.show_drop(&self.conn, shown),
            Asked::DropStatus(status) => {
                self.dnd.set_status(status);
                Ok(())
            }
            Asked::DropDone(action) => self.dnd.done(&self.conn, &self.atoms, action),
            Asked::ReadDrag { mime_type, fd } => self.dnd.read(
                &self.conn,
                &self.atoms,
                &self.screen,
                &mut self.selections,
                mime_type,
                fd,
            ),
        }
    }

    fn release_requestors(&mut self) -> Result<(), WmError> {
        for requestor in self.selections.take_released() {
            let mask = if self.windows.is_client(requestor) {
                windows::client_events()
            } else {
                EventMask::NO_EVENT
            };
            let released = self.conn.change_window_attributes(
                requestor,
                &ChangeWindowAttributesAux::new().event_mask(mask),
            );
            settle(released.map(drop).map_err(Failed::from))?;
        }
        Ok(())
    }

    fn ignore_events_of(&mut self, sequence: u64) {
        self.caused.push(sequence);
    }

    fn root(&self) -> XWindow {
        self.screen.root
    }

    fn is_own(&self, window: XWindow) -> bool {
        window == self.own
            || window == self.settings.window()
            || self.selections.owns(window)
            || self.dnd.owns(window)
    }
}

fn advertise(
    conn: &RustConnection,
    atoms: &Atoms,
    root: XWindow,
    own: XWindow,
) -> Result<(), ConnectionError> {
    // Only what is handled is said to be.
    let supported = [
        atoms._NET_SUPPORTED,
        atoms._NET_SUPPORTING_WM_CHECK,
        atoms._NET_WM_NAME,
        atoms._NET_WM_PID,
        atoms._NET_WM_ICON,
        atoms._NET_WM_WINDOW_TYPE,
        atoms._NET_WM_STATE,
        atoms._NET_WM_STATE_MAXIMIZED_HORZ,
        atoms._NET_WM_STATE_MAXIMIZED_VERT,
        atoms._NET_WM_STATE_FULLSCREEN,
        atoms._NET_WM_STATE_HIDDEN,
        atoms._NET_WM_STATE_FOCUSED,
        atoms._NET_WM_STATE_MODAL,
        atoms._NET_WM_STATE_DEMANDS_ATTENTION,
        atoms._NET_ACTIVE_WINDOW,
        atoms._NET_WM_MOVERESIZE,
        atoms._NET_CLIENT_LIST,
        atoms._NET_CLIENT_LIST_STACKING,
        atoms._NET_WM_OPAQUE_REGION,
        atoms._GTK_FRAME_EXTENTS,
    ];
    conn.change_property32(
        PropMode::REPLACE,
        root,
        atoms._NET_SUPPORTED,
        AtomEnum::ATOM,
        &supported,
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        root,
        atoms._NET_SUPPORTING_WM_CHECK,
        AtomEnum::WINDOW,
        &[own],
    )?;
    for list in [atoms._NET_CLIENT_LIST, atoms._NET_CLIENT_LIST_STACKING] {
        conn.change_property32(PropMode::REPLACE, root, list, AtomEnum::WINDOW, &[])?;
    }
    conn.change_property32(
        PropMode::REPLACE,
        root,
        atoms._NET_ACTIVE_WINDOW,
        AtomEnum::WINDOW,
        &[x11rb::NONE],
    )?;
    Ok(())
}
