//! The clipboard and primary selection between X11 and Wayland apps: an X11
//! client's selection is offered to Wayland apps and read for them, and
//! what a Wayland app copied is offered to X11 clients and handed to them.
//! What is read either way goes through pipes, in chunks the other side
//! takes at its own pace, never held in full when it is large.

use std::{
    collections::HashMap,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    time::{Duration, Instant},
};

use rustix::{event::PollFlags, fs::OFlags, io::Errno, pipe::PipeFlags};
use tracing::debug;
use x11rb::{
    connection::Connection as _,
    protocol::{
        xfixes::{ConnectionExt as _, SelectionEventMask, SelectionNotifyEvent as OwnerNotify},
        xproto::{
            Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux,
            EventMask, PropMode, Property, PropertyNotifyEvent, SELECTION_NOTIFY_EVENT, Screen,
            SelectionNotifyEvent, SelectionRequestEvent, Window as XWindow, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::{
    Failed, Handled, WmEvent,
    atoms::Atoms,
    properties::answer,
    windows::{Windows, client_events},
};
use crate::selection::MAX_TYPES;

/// The most of a selection put in one property; larger ones go in chunks
/// of it (ICCCM 2.7.2). Servers take far larger requests, but say nothing
/// of how large, so this stays at a size known to be taken.
const CHUNK: usize = 64 * 1024;
const MAX_INCOMING: usize = 64;
const MAX_OUTGOING: usize = 64;
/// How long a transfer may move nothing before a new one takes its place
/// among the [`MAX_INCOMING`] or the [`MAX_OUTGOING`].
const STALLED: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Selection {
    Clipboard,
    Primary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    Selection(Selection),
    Drag,
}

struct Proxy {
    atom: Atom,
    window: XWindow,
    ours: bool,
    offered: Vec<String>,
    taken: u32,
}

struct Incoming {
    fd: OwnedFd,
    stage: Stage,
    moved: Instant,
}

enum Stage {
    Converting,
    Waiting,
    Writing {
        data: Vec<u8>,
        written: usize,
        next: Option<u32>,
        chunked: bool,
    },
}

struct Outgoing {
    request: SelectionRequestEvent,
    fd: Option<OwnedFd>,
    data: Vec<u8>,
    chunked: bool,
    unread: bool,
    ended: bool,
    moved: Instant,
}

pub struct Selections {
    clipboard: Proxy,
    primary: Proxy,
    drag: Proxy,
    incoming: HashMap<XWindow, Incoming>,
    outgoing: HashMap<XWindow, Outgoing>,
    names: HashMap<Atom, String>,
    interned: HashMap<String, Atom>,
    released: Vec<XWindow>,
}

impl Selections {
    pub fn new(
        conn: &RustConnection,
        screen: &Screen,
        atoms: &Atoms,
    ) -> Result<Self, x11rb::errors::ReplyOrIdError> {
        let clipboard = Proxy::new(conn, screen, atoms.CLIPBOARD)?;
        let primary = Proxy::new(conn, screen, atoms.PRIMARY)?;
        let drag = Proxy::new(conn, screen, atoms.XdndSelection)?;
        // X11 clients hand what they copied to a clipboard manager as they
        // exit; owning it, and refusing at once, spares them waiting for
        // one there is not.
        conn.set_selection_owner(
            clipboard.window,
            atoms.CLIPBOARD_MANAGER,
            x11rb::CURRENT_TIME,
        )?;
        Ok(Self {
            clipboard,
            primary,
            drag,
            incoming: HashMap::new(),
            outgoing: HashMap::new(),
            names: HashMap::new(),
            interned: HashMap::new(),
            released: Vec::new(),
        })
    }

    /// The windows the selections are handled on.
    pub fn owns(&self, window: XWindow) -> bool {
        window == self.clipboard.window
            || window == self.primary.window
            || window == self.drag.window
            || self.incoming.contains_key(&window)
    }

    /// Requestors done with, whose windows the manager stops listening to.
    pub fn take_released(&mut self) -> Vec<XWindow> {
        std::mem::take(&mut self.released)
            .into_iter()
            .filter(|window| {
                !self
                    .outgoing
                    .get(window)
                    .is_some_and(|outgoing| outgoing.chunked)
            })
            .collect()
    }

    /// The window a drag between X11 and Wayland apps is offered from.
    pub fn drag_window(&self) -> XWindow {
        self.drag.window
    }

    fn proxy(&mut self, of: Of) -> &mut Proxy {
        match of {
            Of::Selection(Selection::Clipboard) => &mut self.clipboard,
            Of::Selection(Selection::Primary) => &mut self.primary,
            Of::Drag => &mut self.drag,
        }
    }

    fn by_atom(&self, atom: Atom) -> Option<Of> {
        [
            (self.clipboard.atom, Of::Selection(Selection::Clipboard)),
            (self.primary.atom, Of::Selection(Selection::Primary)),
            (self.drag.atom, Of::Drag),
        ]
        .into_iter()
        .find_map(|(proxy, of)| (proxy == atom).then_some(of))
    }

    /// Offers `mime_types` to X11 clients in `selection`, or stops offering
    /// anything there.
    pub fn own(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selection: Selection,
        mime_types: Option<Vec<String>>,
    ) -> Handled {
        if let Some(mime_types) = mime_types {
            // Interned now, so TARGETS is answered without waiting.
            self.intern(conn, atoms, &mime_types)?;
            let proxy = self.proxy(Of::Selection(selection));
            proxy.offered = mime_types;
            proxy.ours = true;
            conn.set_selection_owner(proxy.window, proxy.atom, x11rb::CURRENT_TIME)?;
            return Ok(());
        }
        let proxy = self.proxy(Of::Selection(selection));
        if proxy.ours {
            proxy.ours = false;
            proxy.offered.clear();
            conn.set_selection_owner(x11rb::NONE, proxy.atom, proxy.taken)?;
        }
        Ok(())
    }

    /// Reads `selection`, which an X11 client owns, as `mime_type` into
    /// `fd`.
    pub fn read(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        selection: Selection,
        mime_type: &str,
        fd: OwnedFd,
    ) -> Handled {
        let atom = self.proxy(Of::Selection(selection)).atom;
        self.convert(
            conn,
            atoms,
            screen,
            atom,
            mime_type,
            fd,
            x11rb::CURRENT_TIME,
        )
    }

    /// Reads the data of an X11 client's drag as `mime_type` into `fd`, at
    /// `time`, which the drag's source gave.
    pub fn read_drag(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        mime_type: &str,
        fd: OwnedFd,
        time: u32,
    ) -> Handled {
        let atom = self.drag.atom;
        self.convert(conn, atoms, screen, atom, mime_type, fd, time)
    }

    /// Offers the types of a Wayland drag to X11 clients, owning
    /// `XdndSelection` for it; their atoms, as XDND names types.
    pub fn offer_drag(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        mime_types: &[String],
    ) -> Result<Vec<Atom>, Failed> {
        self.intern(conn, atoms, mime_types)?;
        let types = mime_types
            .iter()
            .filter_map(|mime_type| self.known_atom(atoms, mime_type))
            .collect();
        self.drag.offered = mime_types.to_vec();
        self.drag.ours = true;
        conn.set_selection_owner(self.drag.window, self.drag.atom, x11rb::CURRENT_TIME)?;
        Ok(types)
    }

    /// The mime types XDND types name, each once, of the first
    /// [`MAX_TYPES`].
    pub fn mime_types_of(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        targets: &[Atom],
    ) -> Result<Vec<String>, Failed> {
        let targets = &targets[..targets.len().min(MAX_TYPES)];
        let mut mime_types: Vec<String> = Vec::with_capacity(targets.len());
        for mime_type in self.names_of(conn, atoms, targets)? {
            if !mime_types.contains(&mime_type) {
                mime_types.push(mime_type);
            }
        }
        Ok(mime_types)
    }

    #[expect(clippy::too_many_arguments, reason = "a conversion's fields")]
    fn convert(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        selection: Atom,
        mime_type: &str,
        fd: OwnedFd,
        time: u32,
    ) -> Handled {
        let now = Instant::now();
        if self.incoming.len() >= MAX_INCOMING {
            let moved = (self.incoming.iter()).map(|(&window, incoming)| (window, incoming.moved));
            let Some(stalled) = giving_way(moved, now, STALLED) else {
                return Err(Failed::Refused(format!(
                    "a selection read past the {MAX_INCOMING} being read"
                )));
            };
            self.finish_incoming(conn, stalled)?;
        }
        let target = self.atom_of(conn, atoms, mime_type)?;
        if let Err(error) = rustix::fs::fcntl_setfl(&fd, OFlags::WRONLY | OFlags::NONBLOCK) {
            return Err(Failed::Refused(format!("a selection's pipe: {error}")));
        }
        let window = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        conn.convert_selection(window, selection, target, atoms._WL_SELECTION, time)?;
        self.incoming.insert(
            window,
            Incoming {
                fd,
                stage: Stage::Converting,
                moved: now,
            },
        );
        Ok(())
    }

    /// A selection changed hands: an X11 client's is read for what it
    /// offers.
    pub fn owner_changed(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        event: &OwnerNotify,
    ) -> Result<Option<WmEvent>, Failed> {
        let Some(of) = self.by_atom(event.selection) else {
            return Ok(None);
        };
        let proxy = self.proxy(of);
        if event.owner == proxy.window {
            proxy.taken = event.selection_timestamp;
            return Ok(None);
        }
        proxy.ours = false;
        proxy.offered.clear();
        let Of::Selection(selection) = of else {
            return Ok(Some(if event.owner == x11rb::NONE {
                WmEvent::DragGone
            } else {
                WmEvent::DragStarted
            }));
        };
        if event.owner == x11rb::NONE {
            return Ok(Some(WmEvent::Cleared(selection)));
        }
        let window = proxy.window;
        conn.convert_selection(
            window,
            event.selection,
            atoms.TARGETS,
            atoms._WL_SELECTION,
            event.selection_timestamp,
        )?;
        Ok(None)
    }

    /// An owner answered a conversion: what an X11 client offers, or what
    /// it put for a Wayland app to read.
    pub fn notified(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        event: &SelectionNotifyEvent,
    ) -> Result<Option<WmEvent>, Failed> {
        if let Some(Of::Selection(selection)) = self.by_atom(event.selection)
            && event.requestor == self.proxy(Of::Selection(selection)).window
        {
            if event.target != atoms.TARGETS {
                return Ok(None);
            }
            return self.offered(conn, atoms, selection, event.property);
        }
        let Some(incoming) = self.incoming.get_mut(&event.requestor) else {
            return Ok(None);
        };
        if !matches!(incoming.stage, Stage::Converting) {
            return Ok(None);
        }
        if event.property == x11rb::NONE {
            self.finish_incoming(conn, event.requestor)?;
            return Ok(None);
        }
        let Some(piece) = read_piece(conn, atoms, event.requestor, 0)? else {
            self.finish_incoming(conn, event.requestor)?;
            return Ok(None);
        };
        incoming.moved = Instant::now();
        if piece.kind == atoms.INCR {
            // Deleting it asks for the first chunk.
            conn.delete_property(event.requestor, atoms._WL_SELECTION)?;
            incoming.stage = Stage::Waiting;
        } else {
            incoming.stage = Stage::Writing {
                data: piece.data,
                written: 0,
                next: piece.next,
                chunked: false,
            };
        }
        Ok(None)
    }

    fn offered(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selection: Selection,
        property: Atom,
    ) -> Result<Option<WmEvent>, Failed> {
        if property == x11rb::NONE {
            return Ok(Some(WmEvent::Cleared(selection)));
        }
        let window = self.proxy(Of::Selection(selection)).window;
        let targets = answer(conn.get_property(
            true,
            window,
            atoms._WL_SELECTION,
            AtomEnum::ATOM,
            0,
            4096,
        )?)?;
        let targets: Vec<Atom> = targets
            .as_ref()
            .and_then(|reply| reply.value32())
            .map(|targets| {
                targets
                    .filter(|&target| {
                        ![
                            atoms.TARGETS,
                            atoms.TIMESTAMP,
                            atoms.MULTIPLE,
                            atoms.DELETE,
                            atoms.SAVE_TARGETS,
                            atoms.INCR,
                        ]
                        .contains(&target)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mime_types = self.mime_types_of(conn, atoms, &targets)?;
        Ok(Some(WmEvent::Offered(selection, mime_types)))
    }

    /// An X11 client asks for what a Wayland app copied: only while an X11
    /// window has the keyboard, so that X11 apps behind cannot read the
    /// clipboard. What is dragged is read where it is dropped, by then.
    pub fn requested(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        event: &SelectionRequestEvent,
        x11_focused: bool,
    ) -> Result<Option<WmEvent>, Failed> {
        let mut request = *event;
        // Clients from before ICCCM 2 name no property (ICCCM 2.2).
        if request.property == x11rb::NONE {
            request.property = request.target;
        }
        let Some(of) = self
            .by_atom(request.selection)
            .filter(|of| x11_focused || matches!(of, Of::Drag))
        else {
            refuse(conn, &request)?;
            return Ok(None);
        };
        let proxy = self.proxy(of);
        let stale = request.time != x11rb::CURRENT_TIME && request.time < proxy.taken;
        if !proxy.ours
            || request.owner != proxy.window
            || request.requestor == proxy.window
            || stale
        {
            refuse(conn, &request)?;
            return Ok(None);
        }
        let (taken, offered) = (proxy.taken, proxy.offered.clone());
        match request.target {
            target if target == atoms.TARGETS => {
                let mut targets = vec![atoms.TARGETS, atoms.TIMESTAMP];
                for mime_type in &offered {
                    targets.push(self.atom_of(conn, atoms, mime_type)?);
                }
                conn.change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    request.property,
                    AtomEnum::ATOM,
                    &targets,
                )?;
                grant(conn, &request)?;
            }
            target if target == atoms.TIMESTAMP => {
                conn.change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    request.property,
                    AtomEnum::INTEGER,
                    &[taken],
                )?;
                grant(conn, &request)?;
            }
            target if target == atoms.DELETE => grant(conn, &request)?,
            target => {
                let mime_type = self.names_of(conn, atoms, &[target])?.pop();
                let Some(mime_type) = mime_type.filter(|mime_type| offered.contains(mime_type))
                else {
                    refuse(conn, &request)?;
                    return Ok(None);
                };
                if !self.room_for_outgoing(conn, request.requestor)? {
                    refuse(conn, &request)?;
                    return Ok(None);
                }
                let (read, write) = match pipe() {
                    Ok(pipe) => pipe,
                    Err(error) => {
                        refuse(conn, &request)?;
                        return Err(Failed::Refused(format!("no pipe for a selection: {error}")));
                    }
                };
                self.give_up_outgoing(conn, request.requestor)?;
                self.outgoing.insert(
                    request.requestor,
                    Outgoing {
                        request,
                        fd: Some(read),
                        data: Vec::new(),
                        chunked: false,
                        unread: false,
                        ended: false,
                        moved: Instant::now(),
                    },
                );
                return Ok(Some(match of {
                    Of::Selection(selection) => WmEvent::Wanted {
                        selection,
                        mime_type,
                        fd: write,
                    },
                    Of::Drag => WmEvent::DragWanted {
                        mime_type,
                        fd: write,
                    },
                }));
            }
        }
        Ok(None)
    }

    /// A property changed on a transfer's window: the owner's next chunk
    /// came, or the requestor took the last one given.
    pub fn property_changed(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        event: &PropertyNotifyEvent,
    ) -> Handled {
        if event.state == Property::NEW_VALUE
            && event.atom == atoms._WL_SELECTION
            && let Some(incoming) = self.incoming.get_mut(&event.window)
            && matches!(incoming.stage, Stage::Waiting)
        {
            match read_piece(conn, atoms, event.window, 0)? {
                Some(piece) if !piece.data.is_empty() => {
                    incoming.moved = Instant::now();
                    incoming.stage = Stage::Writing {
                        data: piece.data,
                        written: 0,
                        next: piece.next,
                        chunked: true,
                    };
                }
                _ => self.finish_incoming(conn, event.window)?,
            }
            return Ok(());
        }
        if event.state == Property::DELETE
            && let Some(outgoing) = self.outgoing.get_mut(&event.window)
            && outgoing.chunked
            && outgoing.request.property == event.atom
        {
            outgoing.unread = false;
            outgoing.moved = Instant::now();
            if outgoing.ended {
                self.outgoing.remove(&event.window);
                self.released.push(event.window);
            }
        }
        Ok(())
    }

    /// A window is gone, and any transfer it took part in.
    pub fn window_destroyed(&mut self, window: XWindow) {
        self.incoming.remove(&window);
        self.outgoing.remove(&window);
    }

    /// The pipes the manager waits on, and what for.
    pub fn waiting(&self) -> Vec<(BorrowedFd<'_>, PollFlags)> {
        let writing = self
            .incoming
            .values()
            .filter(|incoming| matches!(incoming.stage, Stage::Writing { .. }))
            .map(|incoming| (incoming.fd.as_fd(), PollFlags::OUT));
        let reading = self
            .outgoing
            .values()
            .filter(|outgoing| outgoing.data.len() < CHUNK)
            .filter_map(|outgoing| Some((outgoing.fd.as_ref()?.as_fd(), PollFlags::IN)));
        writing.chain(reading).collect()
    }

    /// Moves every transfer on as far as its pipe lets it.
    pub fn pump(&mut self, conn: &RustConnection, atoms: &Atoms, windows: &Windows) -> Handled {
        let windows_in: Vec<XWindow> = self.incoming.keys().copied().collect();
        for window in windows_in {
            self.pump_incoming(conn, atoms, window)?;
        }
        let requestors: Vec<XWindow> = self.outgoing.keys().copied().collect();
        for requestor in requestors {
            self.pump_outgoing(conn, atoms, windows, requestor)?;
        }
        Ok(())
    }

    fn pump_incoming(&mut self, conn: &RustConnection, atoms: &Atoms, window: XWindow) -> Handled {
        let Some(incoming) = self.incoming.get_mut(&window) else {
            return Ok(());
        };
        let Stage::Writing {
            data,
            written,
            next,
            chunked,
        } = &mut incoming.stage
        else {
            return Ok(());
        };
        loop {
            while *written < data.len() {
                match rustix::io::write(&incoming.fd, &data[*written..]) {
                    Ok(count) => {
                        *written += count;
                        incoming.moved = Instant::now();
                    }
                    Err(Errno::AGAIN) => return Ok(()),
                    Err(Errno::INTR) => {}
                    Err(error) => {
                        debug!("a selection's reader went away: {error}");
                        return self.finish_incoming(conn, window);
                    }
                }
            }
            // The next piece is read only once this one is out, so that a
            // property of any size holds one piece at a time.
            let Some(offset) = *next else {
                break;
            };
            let Some(piece) = read_piece(conn, atoms, window, offset)? else {
                return self.finish_incoming(conn, window);
            };
            incoming.moved = Instant::now();
            (*data, *written, *next) = (piece.data, 0, piece.next);
        }
        if *chunked {
            // Deleting it asks for the next chunk, only now that this one
            // is out: a slow reader slows the owner down.
            conn.delete_property(window, atoms._WL_SELECTION)?;
            incoming.stage = Stage::Waiting;
            Ok(())
        } else {
            self.finish_incoming(conn, window)
        }
    }

    fn finish_incoming(&mut self, conn: &RustConnection, window: XWindow) -> Handled {
        if self.incoming.remove(&window).is_some() {
            conn.destroy_window(window)?;
        }
        Ok(())
    }

    fn pump_outgoing(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        windows: &Windows,
        requestor: XWindow,
    ) -> Handled {
        let Some(outgoing) = self.outgoing.get_mut(&requestor) else {
            return Ok(());
        };
        let mut failed = false;
        while let Some(fd) = &outgoing.fd
            && outgoing.data.len() < CHUNK
        {
            let had = outgoing.data.len();
            outgoing.data.resize(CHUNK, 0);
            match rustix::io::read(fd, &mut outgoing.data[had..]) {
                Ok(0) => {
                    outgoing.data.truncate(had);
                    outgoing.fd = None;
                }
                Ok(count) => {
                    outgoing.data.truncate(had + count);
                    outgoing.moved = Instant::now();
                }
                Err(Errno::AGAIN) => {
                    outgoing.data.truncate(had);
                    break;
                }
                Err(Errno::INTR) => outgoing.data.truncate(had),
                Err(error) => {
                    debug!("a selection's writer failed: {error}");
                    outgoing.data.truncate(had);
                    outgoing.fd = None;
                    failed = true;
                }
            }
        }
        let request = outgoing.request;
        if !outgoing.chunked {
            if failed {
                self.outgoing.remove(&requestor);
                return refuse(conn, &request);
            }
            if outgoing.fd.is_none() {
                conn.change_property8(
                    PropMode::REPLACE,
                    request.requestor,
                    request.property,
                    request.target,
                    &outgoing.data,
                )?;
                self.outgoing.remove(&requestor);
                return grant(conn, &request);
            }
            if outgoing.data.len() < CHUNK {
                return Ok(());
            }
            // Too large for one property: given in chunks, each once the
            // requestor deleted the one before.
            conn.change_window_attributes(
                request.requestor,
                &ChangeWindowAttributesAux::new().event_mask(incr_mask(windows, request.requestor)),
            )?;
            conn.change_property32(
                PropMode::REPLACE,
                request.requestor,
                request.property,
                atoms.INCR,
                &[u32::try_from(CHUNK).unwrap_or(u32::MAX)],
            )?;
            outgoing.chunked = true;
            outgoing.unread = true;
            return grant(conn, &request);
        }
        if outgoing.unread || outgoing.ended {
            return Ok(());
        }
        if outgoing.data.is_empty() && outgoing.fd.is_none() {
            conn.change_property8(
                PropMode::REPLACE,
                request.requestor,
                request.property,
                request.target,
                &[],
            )?;
            outgoing.ended = true;
            outgoing.unread = true;
        } else if outgoing.data.len() >= CHUNK || outgoing.fd.is_none() {
            let rest = outgoing.data.split_off(outgoing.data.len().min(CHUNK));
            let chunk = std::mem::replace(&mut outgoing.data, rest);
            conn.change_property8(
                PropMode::REPLACE,
                request.requestor,
                request.property,
                request.target,
                &chunk,
            )?;
            outgoing.unread = true;
        }
        Ok(())
    }

    /// Whether `requestor` may be handed what it asks for now: past
    /// [`MAX_OUTGOING`], only in the place of the transfer stalled
    /// longest, which gives way.
    fn room_for_outgoing(
        &mut self,
        conn: &RustConnection,
        requestor: XWindow,
    ) -> Result<bool, Failed> {
        if self.outgoing.contains_key(&requestor) || self.outgoing.len() < MAX_OUTGOING {
            return Ok(true);
        }
        let moved = (self.outgoing.iter()).map(|(&window, outgoing)| (window, outgoing.moved));
        let Some(stalled) = giving_way(moved, Instant::now(), STALLED) else {
            return Ok(false);
        };
        self.give_up_outgoing(conn, stalled)?;
        Ok(true)
    }

    fn give_up_outgoing(&mut self, conn: &RustConnection, requestor: XWindow) -> Handled {
        match self.outgoing.remove(&requestor) {
            Some(stalled) if stalled.chunked => self.released.push(requestor),
            Some(stalled) => refuse(conn, &stalled.request)?,
            None => {}
        }
        Ok(())
    }

    fn atom_of(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        mime_type: &str,
    ) -> Result<Atom, Failed> {
        self.intern(conn, atoms, std::slice::from_ref(&mime_type.to_owned()))?;
        Ok(self.known_atom(atoms, mime_type).unwrap_or(x11rb::NONE))
    }

    fn known_atom(&self, atoms: &Atoms, mime_type: &str) -> Option<Atom> {
        match mime_type {
            "text/plain" => Some(atoms.TEXT),
            "text/plain;charset=utf-8" => Some(atoms.UTF8_STRING),
            _ => self.interned.get(mime_type).copied(),
        }
    }

    fn intern(&mut self, conn: &RustConnection, atoms: &Atoms, mime_types: &[String]) -> Handled {
        let mut asked = Vec::new();
        for mime_type in mime_types {
            if self.known_atom(atoms, mime_type).is_none() {
                asked.push((mime_type, conn.intern_atom(false, mime_type.as_bytes())?));
            }
        }
        for (mime_type, cookie) in asked {
            if let Some(reply) = answer(cookie)? {
                self.interned.insert(mime_type.clone(), reply.atom);
                self.names.insert(reply.atom, mime_type.clone());
            }
        }
        Ok(())
    }

    fn names_of(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        targets: &[Atom],
    ) -> Result<Vec<String>, Failed> {
        let mut asked = Vec::new();
        for &target in targets {
            if target != atoms.TEXT
                && target != atoms.UTF8_STRING
                && !self.names.contains_key(&target)
            {
                asked.push((target, conn.get_atom_name(target)?));
            }
        }
        for (target, cookie) in asked {
            if let Some(reply) = answer(cookie)?
                && let Ok(name) = String::from_utf8(reply.name)
            {
                self.interned.insert(name.clone(), target);
                self.names.insert(target, name);
            }
        }
        Ok(targets
            .iter()
            .filter_map(|&target| match target {
                target if target == atoms.TEXT => Some("text/plain".to_owned()),
                target if target == atoms.UTF8_STRING => {
                    Some("text/plain;charset=utf-8".to_owned())
                }
                target => self.names.get(&target).cloned(),
            })
            .collect())
    }
}

impl Proxy {
    fn new(
        conn: &RustConnection,
        screen: &Screen,
        atom: Atom,
    ) -> Result<Self, x11rb::errors::ReplyOrIdError> {
        let window = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        conn.xfixes_select_selection_input(
            window,
            atom,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?;
        Ok(Self {
            atom,
            window,
            ours: false,
            offered: Vec::new(),
            taken: x11rb::CURRENT_TIME,
        })
    }
}

struct Piece {
    kind: Atom,
    data: Vec<u8>,
    next: Option<u32>,
}

fn read_piece(
    conn: &RustConnection,
    atoms: &Atoms,
    window: XWindow,
    offset: u32,
) -> Result<Option<Piece>, x11rb::errors::ConnectionError> {
    let longs = (CHUNK / 4) as u32;
    let Some(reply) = answer(conn.get_property(
        false,
        window,
        atoms._WL_SELECTION,
        AtomEnum::ANY,
        offset,
        longs,
    )?)?
    else {
        return Ok(None);
    };
    let next = (reply.bytes_after > 0)
        .then(|| offset.checked_add(longs))
        .flatten();
    Ok(Some(Piece {
        kind: reply.type_,
        data: reply.value,
        next,
    }))
}

/// Of transfers by when each last moved, the one to give way to a new one
/// at `now`: the one stalled longest, once that is over `stalled`.
fn giving_way(
    moved: impl IntoIterator<Item = (XWindow, Instant)>,
    now: Instant,
    stalled: Duration,
) -> Option<XWindow> {
    let (window, last) = moved.into_iter().min_by_key(|&(_, last)| last)?;
    (now.duration_since(last) > stalled).then_some(window)
}

fn incr_mask(windows: &Windows, requestor: XWindow) -> EventMask {
    let base = EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY;
    if windows.is_client(requestor) {
        base | client_events()
    } else {
        base
    }
}

fn pipe() -> rustix::io::Result<(OwnedFd, OwnedFd)> {
    let (read, write) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC)?;
    rustix::fs::fcntl_setfl(&read, OFlags::NONBLOCK)?;
    Ok((read, write))
}

fn grant(conn: &RustConnection, request: &SelectionRequestEvent) -> Handled {
    notify(conn, request, request.property)
}

pub fn refuse(conn: &RustConnection, request: &SelectionRequestEvent) -> Handled {
    notify(conn, request, x11rb::NONE)
}

fn notify(conn: &RustConnection, request: &SelectionRequestEvent, property: Atom) -> Handled {
    conn.send_event(
        false,
        request.requestor,
        EventMask::NO_EVENT,
        SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::giving_way;

    #[test]
    fn the_read_stalled_longest_gives_way_once_past_the_bound() {
        let start = Instant::now();
        let now = start + Duration::from_secs(30);
        let stalled = Duration::from_secs(10);
        let ago = |seconds: u64| start + Duration::from_secs(30 - seconds);
        assert_eq!(
            giving_way([(1, ago(12)), (2, ago(30)), (3, ago(1))], now, stalled),
            Some(2)
        );
        assert_eq!(giving_way([(1, ago(9)), (2, ago(10))], now, stalled), None);
        assert_eq!(giving_way([], now, stalled), None);
    }
}
