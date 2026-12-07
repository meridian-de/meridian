//! XDND: drags between X11 and Wayland apps. A Wayland drag over an X11
//! window is offered to it as an X11 drag would be, from the window that
//! owns `XdndSelection` for the loop. An X11 drag over Wayland apps finds a
//! window as large as the screen above every other, aware of XDND, which
//! hands what it hears to the loop: shown only while the drag is over
//! Wayland apps, so that over X11 windows the drag goes on between X11
//! clients as it always did.

use std::{collections::VecDeque, os::fd::OwnedFd};

use tracing::debug;

use x11rb::{
    connection::Connection as _,
    protocol::xproto::{
        Atom, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
        CreateWindowAux, EventMask, PropMode, Screen, StackMode, Window as XWindow, WindowClass,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::{Failed, Handled, WmEvent, atoms::Atoms, properties::answer, selection::Selections};

const VERSION: u32 = 5;
const OLDEST: u32 = 2;

/// The drop window's side: as far as X11 coordinates reach, so it covers
/// the screen whatever its size.
const DROP_SIDE: u16 = i16::MAX as u16;
// Matches the concurrent incoming selection transfer cap so a client cannot
// accumulate unbounded pipe fds before XdndPosition or XdndDrop.
const MAX_QUEUED_READS: usize = 64;

/// An action a drag ends in, as XDND names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragAction {
    Copy,
    Move,
    Ask,
}

impl DragAction {
    fn of(atom: Atom, atoms: &Atoms) -> Option<Self> {
        match atom {
            atom if atom == atoms.XdndActionCopy => Some(Self::Copy),
            atom if atom == atoms.XdndActionMove => Some(Self::Move),
            atom if atom == atoms.XdndActionAsk => Some(Self::Ask),
            _ => None,
        }
    }

    fn atom(action: Option<Self>, atoms: &Atoms) -> Atom {
        match action {
            Some(Self::Copy) => atoms.XdndActionCopy,
            Some(Self::Move) => atoms.XdndActionMove,
            Some(Self::Ask) => atoms.XdndActionAsk,
            None => x11rb::NONE,
        }
    }
}

struct Offering {
    target: XWindow,
    send_to: XWindow,
    version: u32,
    waiting: bool,
    next: Option<Position>,
    drop_waiting: bool,
}

#[derive(Debug, Clone, Copy)]
struct Position {
    x: i16,
    y: i16,
    action: Option<DragAction>,
}

#[derive(Debug, Clone, Copy)]
enum Ending {
    Going,
    Done(Option<DragAction>),
}

struct Taking {
    source: XWindow,
    version: u32,
    time: Option<u32>,
    rather: Option<DragAction>,
    dropped: bool,
    wayland: Ending,
    reads: VecDeque<(String, OwnedFd)>,
}

pub struct Dnd {
    drop: XWindow,
    shown: bool,
    offering: Option<Offering>,
    taking: Option<Taking>,
    status: Option<DragAction>,
}

impl Dnd {
    pub fn new(
        conn: &RustConnection,
        screen: &Screen,
        atoms: &Atoms,
    ) -> Result<Self, x11rb::errors::ReplyOrIdError> {
        let drop = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            drop,
            screen.root,
            0,
            0,
            DROP_SIDE,
            DROP_SIDE,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().override_redirect(1),
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            drop,
            atoms.XdndAware,
            AtomEnum::ATOM,
            &[VERSION],
        )?;
        Ok(Self {
            drop,
            shown: false,
            offering: None,
            taking: None,
            status: None,
        })
    }

    pub fn owns(&self, window: XWindow) -> bool {
        window == self.drop
    }

    /// An X11 client began a drag: the Wayland side takes nothing of it
    /// yet.
    pub fn started(&mut self) {
        self.taking = None;
        self.status = None;
    }

    /// Shows the drop window above every other, or hides it.
    pub fn show_drop(&mut self, conn: &RustConnection, shown: bool) -> Handled {
        if shown == self.shown {
            return Ok(());
        }
        self.shown = shown;
        if shown {
            conn.map_window(self.drop)?;
            conn.configure_window(
                self.drop,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
        } else {
            conn.unmap_window(self.drop)?;
        }
        Ok(())
    }

    /// Offers a Wayland drag to `window` as it comes over it.
    #[expect(clippy::too_many_arguments, reason = "an XdndEnter's fields")]
    pub fn enter(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &mut Selections,
        window: XWindow,
        mime_types: &[String],
        position: (i16, i16),
        action: Option<DragAction>,
    ) -> Handled {
        self.offering = None;
        let send_to = xdnd_proxy(conn, atoms, window)?.unwrap_or(window);
        let Some(aware) =
            answer(conn.get_property(false, send_to, atoms.XdndAware, AtomEnum::ATOM, 0, 1)?)?
                .and_then(|reply| reply.value32()?.next())
        else {
            return Ok(());
        };
        if aware < OLDEST {
            return Ok(());
        }
        let version = aware.min(VERSION);
        let types = selections.offer_drag(conn, atoms, mime_types)?;
        let source = selections.drag_window();
        if types.len() > 3 {
            conn.change_property32(
                PropMode::REPLACE,
                source,
                atoms.XdndTypeList,
                AtomEnum::ATOM,
                &types,
            )?;
        } else {
            conn.delete_property(source, atoms.XdndTypeList)?;
        }
        let first = |index: usize| types.get(index).copied().unwrap_or(x11rb::NONE);
        let more = u32::from(types.len() > 3);
        send(
            conn,
            send_to,
            window,
            atoms.XdndEnter,
            [source, version << 24 | more, first(0), first(1), first(2)],
        )?;
        self.offering = Some(Offering {
            target: window,
            send_to,
            version,
            waiting: false,
            next: None,
            drop_waiting: false,
        });
        self.motion(
            conn,
            atoms,
            selections,
            Position {
                x: position.0,
                y: position.1,
                action,
            },
        )
    }

    fn motion(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &Selections,
        position: Position,
    ) -> Handled {
        let Some(offering) = &mut self.offering else {
            return Ok(());
        };
        if offering.waiting {
            offering.next = Some(position);
            return Ok(());
        }
        offering.waiting = true;
        // Packed as XDND has it, each coordinate in 16 bits.
        let at =
            (u32::from(position.x.cast_unsigned()) << 16) | u32::from(position.y.cast_unsigned());
        send(
            conn,
            offering.send_to,
            offering.target,
            atoms.XdndPosition,
            [
                selections.drag_window(),
                0,
                at,
                x11rb::CURRENT_TIME,
                DragAction::atom(position.action, atoms),
            ],
        )
    }

    pub fn moved(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &Selections,
        position: (i16, i16),
        action: Option<DragAction>,
    ) -> Handled {
        self.motion(
            conn,
            atoms,
            selections,
            Position {
                x: position.0,
                y: position.1,
                action,
            },
        )
    }

    /// The Wayland drag left the X11 window it was offered to.
    pub fn leave(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &Selections,
    ) -> Handled {
        let Some(offering) = self.offering.take() else {
            return Ok(());
        };
        send(
            conn,
            offering.send_to,
            offering.target,
            atoms.XdndLeave,
            [selections.drag_window(), 0, 0, 0, 0],
        )
    }

    /// The Wayland drag is dropped on the X11 window it is offered to, once
    /// its last position is answered.
    pub fn drop(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &Selections,
    ) -> Handled {
        let Some(offering) = &mut self.offering else {
            return Ok(());
        };
        if offering.waiting {
            offering.drop_waiting = true;
            return Ok(());
        }
        send_drop(conn, atoms, selections, offering)
    }

    fn status(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &Selections,
        data: [u32; 5],
    ) -> Result<Option<WmEvent>, Failed> {
        let Some(offering) = &mut self.offering else {
            return Ok(None);
        };
        if data[0] != offering.target && data[0] != offering.send_to {
            return Ok(None);
        }
        offering.waiting = false;
        let action = if offering.version >= 2 {
            DragAction::of(data[4], atoms)
        } else {
            Some(DragAction::Copy)
        };
        let accepted = data[1] & 1 != 0 && action.is_some();
        if let Some(next) = offering.next.take() {
            self.motion(conn, atoms, selections, next)?;
        } else if offering.drop_waiting && accepted {
            send_drop(conn, atoms, selections, offering)?;
        } else if offering.drop_waiting {
            self.leave(conn, atoms, selections)?;
            return Ok(Some(WmEvent::DragFinished {
                accepted: false,
                action: None,
            }));
        }
        Ok(Some(WmEvent::DragStatus { accepted, action }))
    }

    fn finished(&mut self, atoms: &Atoms, data: [u32; 5]) -> Option<WmEvent> {
        let offering = self.offering.as_ref()?;
        if data[0] != offering.target && data[0] != offering.send_to {
            return None;
        }
        let version = offering.version;
        self.offering = None;
        // Before version 5 it says nothing more than that it is done.
        let (accepted, action) = if version >= 5 {
            (data[1] & 1 != 0, DragAction::of(data[2], atoms))
        } else {
            (true, None)
        };
        Some(WmEvent::DragFinished { accepted, action })
    }

    /// What the Wayland side takes of the X11 drag over it.
    pub fn set_status(&mut self, status: Option<DragAction>) {
        self.status = status;
    }

    /// The Wayland side is done with the X11 drag, having taken it with
    /// `action`, or not at all: the source hears so once it dropped.
    pub fn done(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        action: Option<DragAction>,
    ) -> Handled {
        let Some(taking) = &mut self.taking else {
            return Ok(());
        };
        if !taking.dropped {
            taking.wayland = Ending::Done(action);
            return Ok(());
        }
        let taking = self.taking.take().expect("the drag taken");
        self.finish(conn, atoms, &taking, action)
    }

    fn finish(
        &self,
        conn: &RustConnection,
        atoms: &Atoms,
        taking: &Taking,
        action: Option<DragAction>,
    ) -> Handled {
        let data = if taking.version >= 5 {
            [
                self.drop,
                u32::from(action.is_some()),
                DragAction::atom(action, atoms),
                0,
                0,
            ]
        } else {
            [self.drop, 0, 0, 0, 0]
        };
        send(conn, taking.source, taking.source, atoms.XdndFinished, data)
    }

    /// Reads the X11 drag's data as `mime_type` into `fd`, once the source
    /// gave the time it is read at.
    pub fn read(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        selections: &mut Selections,
        mime_type: String,
        fd: OwnedFd,
    ) -> Handled {
        let Some(taking) = &mut self.taking else {
            return Ok(());
        };
        if let Some(time) = taking.time {
            return selections.read_drag(conn, atoms, screen, &mime_type, fd, time);
        }
        if taking.reads.len() >= MAX_QUEUED_READS {
            return Err(Failed::Refused(format!(
                "a drag read past the {MAX_QUEUED_READS} queued"
            )));
        }
        taking.reads.push_back((mime_type, fd));
        Ok(())
    }

    /// Takes a client message the XDND windows were sent.
    pub fn client_message(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        selections: &mut Selections,
        event: &ClientMessageEvent,
        tell: &mut dyn FnMut(WmEvent),
    ) -> Handled {
        let data = event.data.as_data32();
        let kind = event.type_;
        if event.window == selections.drag_window() {
            let heard = if kind == atoms.XdndStatus {
                self.status(conn, atoms, selections, data)?
            } else if kind == atoms.XdndFinished {
                self.finished(atoms, data)
            } else {
                None
            };
            if let Some(heard) = heard {
                tell(heard);
            }
            return Ok(());
        }
        if event.window != self.drop {
            return Ok(());
        }
        if kind == atoms.XdndEnter {
            if let Some(heard) = self.entered(conn, atoms, selections, data)? {
                tell(heard);
            }
        } else if kind == atoms.XdndPosition {
            if let Some(heard) = self.positioned(conn, atoms, screen, selections, data)? {
                tell(heard);
            }
        } else if kind == atoms.XdndLeave {
            if self.taking.as_ref().is_some_and(|t| t.source == data[0]) {
                self.taking = None;
            }
        } else if kind == atoms.XdndDrop {
            self.dropped(conn, atoms, screen, selections, data)?;
        }
        Ok(())
    }

    fn entered(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        selections: &mut Selections,
        data: [u32; 5],
    ) -> Result<Option<WmEvent>, Failed> {
        let version = data[1] >> 24;
        if !(OLDEST..=VERSION).contains(&version) {
            return Ok(None);
        }
        let source = data[0];
        let types: Vec<Atom> = if data[1] & 1 == 0 {
            data[2..5]
                .iter()
                .copied()
                .filter(|&atom| atom != x11rb::NONE)
                .collect()
        } else {
            answer(conn.get_property(
                false,
                source,
                atoms.XdndTypeList,
                AtomEnum::ATOM,
                0,
                4096,
            )?)?
            .and_then(|reply| reply.value32().map(Iterator::collect))
            .unwrap_or_default()
        };
        let mime_types = selections.mime_types_of(conn, atoms, &types)?;
        self.taking = Some(Taking {
            source,
            version,
            time: None,
            rather: None,
            dropped: false,
            wayland: Ending::Going,
            reads: VecDeque::new(),
        });
        Ok(Some(WmEvent::DragOffered {
            mime_types,
            actions: vec![DragAction::Copy],
        }))
    }

    fn positioned(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        selections: &mut Selections,
        data: [u32; 5],
    ) -> Result<Option<WmEvent>, Failed> {
        let Some(taking) = self.taking.as_mut().filter(|t| t.source == data[0]) else {
            return Ok(None);
        };
        let time = data[3];
        taking.time = Some(time);
        let rather = DragAction::of(data[4], atoms)
            .filter(|action| taking.version >= 2 && *action != DragAction::Copy);
        let heard = (rather != taking.rather).then(|| {
            taking.rather = rather;
            let mut actions = vec![DragAction::Copy];
            actions.extend(rather);
            WmEvent::DragActions(actions)
        });
        send(
            conn,
            taking.source,
            taking.source,
            atoms.XdndStatus,
            [
                self.drop,
                // Bit 1: positions are wanted wherever the pointer goes.
                u32::from(self.status.is_some()) | 2,
                0,
                0,
                DragAction::atom(self.status, atoms),
            ],
        )?;
        drain_reads(&mut taking.reads, conn, atoms, screen, selections, time)?;
        Ok(heard)
    }

    fn dropped(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        screen: &Screen,
        selections: &mut Selections,
        data: [u32; 5],
    ) -> Handled {
        let Some(taking) = self.taking.as_mut().filter(|t| t.source == data[0]) else {
            return Ok(());
        };
        taking.dropped = true;
        let time = data[2];
        taking.time = Some(time);
        drain_reads(&mut taking.reads, conn, atoms, screen, selections, time)?;
        if let Ending::Done(action) = taking.wayland {
            let taking = self.taking.take().expect("the drag taken");
            self.finish(conn, atoms, &taking, action)?;
        }
        Ok(())
    }
}

fn drain_reads(
    reads: &mut VecDeque<(String, OwnedFd)>,
    conn: &RustConnection,
    atoms: &Atoms,
    screen: &Screen,
    selections: &mut Selections,
    time: u32,
) -> Handled {
    while let Some((mime_type, fd)) = reads.pop_front() {
        match selections.read_drag(conn, atoms, screen, &mime_type, fd, time) {
            Ok(()) => {}
            Err(Failed::Refused(error)) => {
                debug!("a queued drag read was not made: {error}");
            }
            Err(error @ Failed::Gone(_)) => return Err(error),
        }
    }
    Ok(())
}

fn send_drop(
    conn: &RustConnection,
    atoms: &Atoms,
    selections: &Selections,
    offering: &mut Offering,
) -> Handled {
    offering.drop_waiting = false;
    send(
        conn,
        offering.send_to,
        offering.target,
        atoms.XdndDrop,
        [selections.drag_window(), 0, x11rb::CURRENT_TIME, 0, 0],
    )
}

fn xdnd_proxy(
    conn: &RustConnection,
    atoms: &Atoms,
    window: XWindow,
) -> Result<Option<XWindow>, Failed> {
    let named = |of: XWindow| -> Result<Option<XWindow>, Failed> {
        Ok(
            answer(conn.get_property(false, of, atoms.XdndProxy, AtomEnum::WINDOW, 0, 1)?)?
                .and_then(|reply| reply.value32()?.next()),
        )
    };
    let Some(proxy) = named(window)? else {
        return Ok(None);
    };
    Ok((named(proxy)? == Some(proxy)).then_some(proxy))
}

fn send(
    conn: &RustConnection,
    to: XWindow,
    window: XWindow,
    kind: Atom,
    data: [u32; 5],
) -> Handled {
    conn.send_event(
        false,
        to,
        EventMask::NO_EVENT,
        ClientMessageEvent::new(32, window, kind, data),
    )?;
    Ok(())
}
