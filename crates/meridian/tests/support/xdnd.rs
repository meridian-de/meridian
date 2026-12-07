//! XDND as X11 apps speak it: an X11 window text is dragged out of, and
//! one text is dropped on, each on a thread of its own with a connection of
//! its own, as XDND has its sources and targets.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{
        Event,
        xproto::{
            AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window,
            WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::{Session, heard::Listener, xauth};

const VERSION: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Xdnd {
    /// The source began dragging, owning `XdndSelection`.
    Dragging,
    /// The window the source is over takes the drag, as its status said.
    Accepted,
    /// The source heard the drop is done with, taken or not.
    Finished { accepted: bool },
    /// A drag came over the target, offering these types.
    Entered(Vec<String>),
    /// The target received a position message and is waiting to answer.
    Positioned,
    /// The target received `XdndLeave`.
    Left,
    /// The target received `XdndDrop`.
    DropRequested,
    /// What the target read of what was dropped on it.
    Dropped(String),
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        UTF8_STRING,
        TARGETS,
        XdndAware,
        XdndSelection,
        XdndEnter,
        XdndPosition,
        XdndStatus,
        XdndLeave,
        XdndDrop,
        XdndFinished,
        XdndActionCopy,
        XdndTypeList,
        DROPPED,
    }
}

fn open(
    session: &Session,
    title: &str,
    events: EventMask,
) -> (RustConnection, Window, Window, Atoms) {
    let display = session.x11_display().expect("an X11 display");
    let authority = session.x11_authority().expect("a cookie");
    let (connection, screen) = (xauth::connect_with(display, authority), 0);
    let root = connection.setup().roots[screen].root;
    let atoms = Atoms::new(&connection).unwrap().reply().unwrap();
    let window = connection.generate_id().unwrap();
    connection
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            240,
            160,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new()
                .background_pixel(0x0030_60C0)
                .event_mask(events),
        )
        .unwrap();
    connection
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )
        .unwrap();
    (connection, root, window, atoms)
}

fn send(connection: &RustConnection, to: Window, kind: u32, data: [u32; 5]) {
    connection
        .send_event(
            false,
            to,
            EventMask::NO_EVENT,
            ClientMessageEvent::new(32, to, kind, data),
        )
        .unwrap();
}

fn aware_under(connection: &RustConnection, root: Window, atoms: &Atoms) -> Option<Window> {
    let mut window = root;
    loop {
        let child = connection.query_pointer(window).ok()?.reply().ok()?.child;
        if child == NONE {
            return None;
        }
        let aware = connection
            .get_property(false, child, atoms.XdndAware, AtomEnum::ATOM, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        if aware.value_len > 0 {
            return Some(child);
        }
        window = child;
    }
}

/// An X11 window titled `title` that drags `text` from where it is
/// pressed, until the drop is done with.
pub fn source(session: &Session, title: &str, text: &str) -> Listener<Xdnd> {
    source_with(session, title, text, true)
}

/// As [`source`], sending `XdndEnter` and `XdndDrop` without `XdndPosition`.
pub fn source_without_position(session: &Session, title: &str, text: &str) -> Listener<Xdnd> {
    source_with(session, title, text, false)
}

fn source_with(session: &Session, title: &str, text: &str, send_position: bool) -> Listener<Xdnd> {
    let (heard, receiver) = mpsc::channel();
    let (connection, root, window, atoms) = open(
        session,
        title,
        EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
    );
    connection.map_window(window).unwrap();
    connection.flush().unwrap();
    let text = text.to_owned();
    thread::spawn(move || {
        let mut dragging = false;
        let mut target: Option<Window> = None;
        let mut accepted = false;
        while let Ok(event) = connection.wait_for_event() {
            match event {
                Event::ButtonPress(press) => {
                    connection
                        .set_selection_owner(window, atoms.XdndSelection, press.time)
                        .unwrap();
                    dragging = true;
                    let _ = heard.send(Xdnd::Dragging);
                }
                Event::MotionNotify(motion) if dragging => {
                    let under = aware_under(&connection, root, &atoms);
                    if under != target {
                        if let Some(old) = target {
                            send(&connection, old, atoms.XdndLeave, [window, 0, 0, 0, 0]);
                        }
                        if let Some(new) = under {
                            send(
                                &connection,
                                new,
                                atoms.XdndEnter,
                                [window, VERSION << 24, atoms.UTF8_STRING, 0, 0],
                            );
                        }
                        target = under;
                        accepted = false;
                    }
                    if send_position && let Some(target) = target {
                        let at = (u32::from(motion.root_x.cast_unsigned()) << 16)
                            | u32::from(motion.root_y.cast_unsigned());
                        send(
                            &connection,
                            target,
                            atoms.XdndPosition,
                            [window, 0, at, motion.time, atoms.XdndActionCopy],
                        );
                    }
                }
                Event::ClientMessage(message) if message.type_ == atoms.XdndStatus => {
                    let now = message.data.as_data32()[1] & 1 != 0;
                    if now && !accepted {
                        let _ = heard.send(Xdnd::Accepted);
                    }
                    accepted = now;
                }
                Event::ButtonRelease(release) if dragging => {
                    dragging = false;
                    match target {
                        Some(target) if accepted || !send_position => send(
                            &connection,
                            target,
                            atoms.XdndDrop,
                            [window, 0, release.time, 0, 0],
                        ),
                        Some(target) => {
                            send(&connection, target, atoms.XdndLeave, [window, 0, 0, 0, 0]);
                        }
                        None => {}
                    }
                }
                Event::SelectionRequest(request) => {
                    hand_over(&connection, &atoms, &request, &text);
                }
                Event::ClientMessage(message) if message.type_ == atoms.XdndFinished => {
                    let accepted = message.data.as_data32()[1] & 1 != 0;
                    let _ = heard.send(Xdnd::Finished { accepted });
                }
                _ => {}
            }
            connection.flush().unwrap();
        }
    });
    Listener::new(receiver)
}

/// An X11 window titled `title` that takes text dropped on it, copying it.
pub fn target(session: &Session, title: &str) -> Listener<Xdnd> {
    target_with(session, title, None)
}

/// An X11 target that accepts `XdndPosition` until `arm` is set, then pauses
/// the next `XdndPosition` until `release` fires and rejects it with `accepted = 0`.
pub fn rejecting_target(
    session: &Session,
    title: &str,
) -> (Listener<Xdnd>, Arc<AtomicBool>, mpsc::Sender<()>) {
    let arm = Arc::new(AtomicBool::new(false));
    let (release_tx, release_rx) = mpsc::channel();
    let listener = target_with(session, title, Some((Arc::clone(&arm), release_rx)));
    (listener, arm, release_tx)
}

fn offered_types(connection: &RustConnection, atoms: &Atoms, data: [u32; 5]) -> Vec<String> {
    let source = data[0];
    let types: Vec<u32> = if data[1] & 1 == 0 {
        data[2..5]
            .iter()
            .copied()
            .filter(|&atom| atom != NONE)
            .collect()
    } else {
        connection
            .get_property(false, source, atoms.XdndTypeList, AtomEnum::ATOM, 0, 64)
            .expect("type list request")
            .reply()
            .expect("type list reply")
            .value32()
            .map(Iterator::collect)
            .unwrap_or_default()
    };
    types
        .into_iter()
        .filter_map(|atom| {
            connection
                .get_atom_name(atom)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
        })
        .collect()
}

fn target_with(
    session: &Session,
    title: &str,
    reject_gate: Option<(Arc<AtomicBool>, mpsc::Receiver<()>)>,
) -> Listener<Xdnd> {
    let (heard, receiver) = mpsc::channel();
    let (connection, _root, window, atoms) = open(session, title, EventMask::PROPERTY_CHANGE);
    connection
        .change_property32(
            PropMode::REPLACE,
            window,
            atoms.XdndAware,
            AtomEnum::ATOM,
            &[VERSION],
        )
        .unwrap();
    connection.map_window(window).unwrap();
    connection.flush().unwrap();
    thread::spawn(move || {
        let mut source = NONE;
        while let Ok(event) = connection.wait_for_event() {
            match event {
                Event::ClientMessage(message) if message.type_ == atoms.XdndEnter => {
                    let data = message.data.as_data32();
                    source = data[0];
                    let _ = heard.send(Xdnd::Entered(offered_types(&connection, &atoms, data)));
                }
                Event::ClientMessage(message) if message.type_ == atoms.XdndPosition => {
                    if let Some((arm, gate)) = &reject_gate
                        && arm.swap(false, Ordering::SeqCst)
                    {
                        let _ = heard.send(Xdnd::Positioned);
                        let _ = gate.recv();
                        send(
                            &connection,
                            source,
                            atoms.XdndStatus,
                            [window, 0, 0, 0, NONE],
                        );
                    } else {
                        send(
                            &connection,
                            source,
                            atoms.XdndStatus,
                            [window, 1 | 2, 0, 0, atoms.XdndActionCopy],
                        );
                    }
                }
                Event::ClientMessage(message) if message.type_ == atoms.XdndLeave => {
                    let _ = heard.send(Xdnd::Left);
                }
                Event::ClientMessage(message) if message.type_ == atoms.XdndDrop => {
                    if reject_gate.is_some() {
                        let _ = heard.send(Xdnd::DropRequested);
                    } else {
                        let time = message.data.as_data32()[2];
                        connection
                            .convert_selection(
                                window,
                                atoms.XdndSelection,
                                atoms.UTF8_STRING,
                                atoms.DROPPED,
                                if time == 0 { CURRENT_TIME } else { time },
                            )
                            .unwrap();
                    }
                }
                Event::SelectionNotify(notify) if notify.property != NONE => {
                    let text = connection
                        .get_property(true, window, atoms.DROPPED, AtomEnum::ANY, 0, 1 << 16)
                        .unwrap()
                        .reply()
                        .unwrap()
                        .value;
                    let _ = heard.send(Xdnd::Dropped(String::from_utf8_lossy(&text).into_owned()));
                    send(
                        &connection,
                        source,
                        atoms.XdndFinished,
                        [window, 1, atoms.XdndActionCopy, 0, 0],
                    );
                }
                _ => {}
            }
            connection.flush().unwrap();
        }
    });
    Listener::new(receiver)
}

fn hand_over(
    connection: &RustConnection,
    atoms: &Atoms,
    request: &SelectionRequestEvent,
    text: &str,
) {
    let property = if request.target == atoms.UTF8_STRING {
        connection
            .change_property8(
                PropMode::REPLACE,
                request.requestor,
                request.property,
                atoms.UTF8_STRING,
                text.as_bytes(),
            )
            .unwrap();
        request.property
    } else if request.target == atoms.TARGETS {
        connection
            .change_property32(
                PropMode::REPLACE,
                request.requestor,
                request.property,
                AtomEnum::ATOM,
                &[atoms.TARGETS, atoms.UTF8_STRING],
            )
            .unwrap();
        request.property
    } else {
        NONE
    };
    connection
        .send_event(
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
        )
        .unwrap();
}
