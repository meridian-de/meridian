//! Drags: what a client drags, offered to the client it is over, and let
//! go of there. A drag let go where no window is, of data that says the
//! desktop may take it, counts as accepted instead of canceled: apps
//! read that as a tab or a toolbar dragged out of their window, and make
//! it a window of its own. Drags between X11 and Wayland apps go through
//! the X11 window manager, which speaks XDND to X11 clients.

use std::{
    os::fd::{AsFd, OwnedFd},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use smithay::{
    backend::input::InputTime,
    input::{
        pointer::{
            AxisFrame, ButtonEvent, ClickGrab, Focus, GestureHoldBeginEvent, GestureHoldEndEvent,
            GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
            GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent,
            GrabStartData as PointerStart, MotionEvent, PointerGrab, PointerInnerHandle,
            RelativeMotionEvent,
        },
        touch::{
            DownEvent, GrabStartData as TouchStart, MotionEvent as TouchMotionEvent,
            OrientationEvent, ShapeEvent, TouchDownGrab, TouchGrab, TouchInnerHandle, UpEvent,
        },
    },
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, Resource, WEnum,
        backend::ClientId,
        protocol::{
            wl_data_device::{self, WlDataDevice},
            wl_data_device_manager::DndAction,
            wl_data_offer::{self, WlDataOffer},
            wl_data_source::WlDataSource,
            wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point, SERIAL_COUNTER, Serial},
    wayland::{Dispatch2, compositor},
};

use super::{Offered, data_device::source_actions};
use crate::{
    state::{ClientState, DragIcon, State},
    xwayland::{
        Shared,
        wm::{Asked, DragAction},
    },
};

const ICON_ROLE: &str = "dnd_icon";

const ROOT_WINDOW_DROP: &str = "application/x-rootwindow-drop";

const ACTIONS: DndAction = DndAction::Copy.union(DndAction::Move).union(DndAction::Ask);

pub enum DragSource {
    Data(WlDataSource),
    /// A drag kept within the client it began in, which hands its data
    /// over itself.
    Local(ClientId),
    /// An X11 client's drag, read through the window manager.
    X11(Rc<Shared>),
}

struct X11Target {
    shared: Rc<Shared>,
    accepted: bool,
    action: DndAction,
}

fn drag_action(action: DndAction) -> Option<DragAction> {
    match action {
        DndAction::Copy => Some(DragAction::Copy),
        DndAction::Move => Some(DragAction::Move),
        DndAction::Ask => Some(DragAction::Ask),
        _ => None,
    }
}

fn dnd_action(action: Option<DragAction>) -> DndAction {
    match action {
        Some(DragAction::Copy) => DndAction::Copy,
        Some(DragAction::Move) => DndAction::Move,
        Some(DragAction::Ask) => DndAction::Ask,
        None => DndAction::empty(),
    }
}

struct Session {
    id: u64,
    source: DragSource,
    mime_types: Arc<[String]>,
    source_actions: DndAction,
    offers: Vec<WlDataOffer>,
    x11_target: Option<X11Target>,
    told_x11: Option<DndAction>,
    accepted: Option<String>,
    offer_actions: DndAction,
    preferred: DndAction,
    chosen: DndAction,
    dropped: bool,
}

impl Session {
    fn source(&self) -> Option<&WlDataSource> {
        match &self.source {
            DragSource::Data(source) => Some(source),
            DragSource::Local(_) | DragSource::X11(_) => None,
        }
    }

    fn send(&self, mime_type: String, fd: OwnedFd) {
        if !self.mime_types.contains(&mime_type) {
            return;
        }
        match &self.source {
            DragSource::Data(source) => source.send(mime_type, fd.as_fd()),
            DragSource::X11(shared) => shared.ask(Asked::ReadDrag { mime_type, fd }),
            DragSource::Local(_) => {}
        }
    }

    fn negotiated(&self) -> DndAction {
        if let Some(target) = &self.x11_target {
            let taken = target.accepted && self.source_actions.contains(target.action);
            return if taken {
                target.action
            } else {
                DndAction::empty()
            };
        }
        if self.offers.is_empty() {
            return DndAction::empty();
        }
        let (actions, preferred) = if self.offers.iter().any(|offer| offer.version() >= 3) {
            (self.offer_actions, self.preferred)
        } else {
            (DndAction::Copy, DndAction::Copy)
        };
        let available = self.source_actions & actions;
        if !preferred.is_empty() && available.contains(preferred) {
            return preferred;
        }
        [DndAction::Copy, DndAction::Move, DndAction::Ask]
            .into_iter()
            .find(|action| available.contains(*action))
            .unwrap_or(DndAction::empty())
    }

    fn renegotiate(&mut self) {
        let chosen = self.negotiated();
        if chosen != self.chosen {
            self.chosen = chosen;
            for offer in self.offers.iter().filter(|offer| offer.version() >= 3) {
                offer.action(chosen);
            }
            if let Some(source) = self.source().filter(|source| source.version() >= 3) {
                source.action(chosen);
            }
        }
        if let DragSource::X11(shared) = &self.source {
            let status = self.takes().then_some(self.chosen);
            if status != self.told_x11 {
                self.told_x11 = status;
                shared.ask(Asked::DropStatus(status.and_then(drag_action)));
            }
        }
    }

    fn proposed(&self) -> Option<DragAction> {
        [DndAction::Copy, DndAction::Move, DndAction::Ask]
            .into_iter()
            .find(|action| self.source_actions.contains(*action))
            .and_then(drag_action)
    }

    fn takes(&self) -> bool {
        if let Some(target) = &self.x11_target {
            return target.accepted && !self.chosen.is_empty();
        }
        !self.offers.is_empty()
            && !self.chosen.is_empty()
            && (self.accepted.is_some() || self.offers.iter().all(|offer| offer.version() < 3))
    }

    fn drop_performed(&self) {
        if let Some(source) = self.source().filter(|source| source.version() >= 3) {
            source.dnd_drop_performed();
        }
    }

    fn finished(&self) {
        match &self.source {
            DragSource::Data(source) if source.version() >= 3 => source.dnd_finished(),
            DragSource::X11(shared) => shared.ask(Asked::DropDone(drag_action(self.chosen))),
            _ => {}
        }
    }

    fn cancelled(&self) {
        match &self.source {
            DragSource::Data(source) => source.cancelled(),
            DragSource::X11(shared) => shared.ask(Asked::DropDone(None)),
            DragSource::Local(_) => {}
        }
    }
}

struct Held {
    source: DragSource,
    mime_types: Arc<[String]>,
    source_actions: DndAction,
    from: Point<f64, Logical>,
}

struct Holding {
    session: u64,
    location: Point<f64, Logical>,
    over: Option<Over>,
}

struct Over {
    surface: WlSurface,
    devices: Vec<WlDataDevice>,
}

#[derive(Default)]
pub struct Drags {
    next: u64,
    holding: Option<Holding>,
    sessions: Vec<Session>,
    x11_target: Option<u64>,
}

impl Drags {
    fn session(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    fn end(&mut self, id: u64) {
        self.sessions.retain(|session| session.id != id);
        if self.x11_target == Some(id) {
            self.x11_target = None;
        }
    }

    fn of_x11_target(&mut self) -> Option<&mut Session> {
        let id = self.x11_target?;
        self.session(id)
    }

    fn held_from_x11(&mut self) -> Option<&mut Session> {
        let id = self.holding.as_ref()?.session;
        self.session(id)
            .filter(|session| matches!(session.source, DragSource::X11(_)))
    }

    fn of_offer(&mut self, data: &DragOffer, offer: &WlDataOffer) -> Option<&mut Session> {
        self.session(data.session)
            .filter(|session| session.offers.contains(offer))
    }
}

impl State {
    pub(super) fn start_drag(
        &mut self,
        device: &WlDataDevice,
        source: Option<WlDataSource>,
        origin: &WlSurface,
        icon: Option<WlSurface>,
        serial: Serial,
    ) {
        let own = |surface: &WlSurface| surface.id().same_client_as(&origin.id());
        let pointer = self
            .seat
            .get_pointer()
            .filter(|pointer| pointer.has_grab(serial))
            .and_then(|pointer| pointer.grab_start_data())
            .filter(|start| start.focus.as_ref().is_some_and(|(focus, _)| own(focus)));
        let touch = self
            .seat
            .get_touch()
            .filter(|touch| pointer.is_none() && touch.has_grab(serial))
            .and_then(|touch| touch.grab_start_data())
            .filter(|start| start.focus.as_ref().is_some_and(|(focus, _)| own(focus)));
        let Some(from) = pointer
            .as_ref()
            .map(|start| start.location)
            .or(touch.as_ref().map(|start| start.location))
            .filter(|_| self.selections.drags.holding.is_none())
        else {
            if let Some(source) = source {
                source.cancelled();
            }
            return;
        };
        if let Some(icon) = &icon
            && compositor::give_role(icon, ICON_ROLE).is_err()
        {
            device.post_error(wl_data_device::Error::Role, "the icon has another role");
            return;
        }
        let (source, mime_types, source_actions) = if let Some(source) = source {
            // Used before, against the protocol: clients do it, so it is let
            // be.
            let (mime_types, _) = source
                .data::<Offered>()
                .expect("a data source's types")
                .use_up();
            let actions = source_actions(&source);
            (DragSource::Data(source), mime_types, actions)
        } else {
            let Some(client) = origin.client() else {
                return;
            };
            (
                DragSource::Local(client.id()),
                Arc::from([]),
                DndAction::empty(),
            )
        };
        let thrown_away = mime_types
            .iter()
            .any(|mime_type| mime_type == meridian_motion::THROWN_AWAY);
        self.shell.drag_icon = icon.map(|surface| DragIcon {
            surface,
            offset: Point::default(),
            home: (!thrown_away).then_some(from),
        });
        self.shell.drag_finger = touch.as_ref().map(|start| (start.slot, from));
        // The drag holds the pointer now, not the menus it came out of.
        self.menu_press = None;
        if let DragSource::Data(source) = &source {
            self.carry_with(source);
        }
        let start = match (pointer, touch) {
            (Some(start), _) => Start::Pointer(start),
            (None, Some(start)) => Start::Touch(start),
            (None, None) => return,
        };
        let held = Held {
            source,
            mime_types,
            source_actions,
            from,
        };
        self.hold_drag(held, start, None, serial);
    }

    fn hold_drag(
        &mut self,
        held: Held,
        start: Start,
        keep: Option<(WlSurface, Point<f64, Logical>)>,
        serial: Serial,
    ) {
        let drags = &mut self.selections.drags;
        drags.next += 1;
        let id = drags.next;
        drags.sessions.push(Session {
            id,
            source: held.source,
            mime_types: held.mime_types,
            source_actions: held.source_actions,
            offers: Vec::new(),
            x11_target: None,
            told_x11: None,
            accepted: None,
            offer_actions: DndAction::empty(),
            preferred: DndAction::empty(),
            chosen: DndAction::empty(),
            dropped: false,
        });
        drags.holding = Some(Holding {
            session: id,
            location: held.from,
            over: None,
        });
        let focus = if keep.is_some() {
            Focus::Keep
        } else {
            Focus::Clear
        };
        match start {
            Start::Pointer(_) => {
                let pointer = self.seat.get_pointer().expect("the drag's pointer");
                let grab = DragGrab {
                    session: id,
                    start,
                    keep,
                    dropping: false,
                };
                pointer.set_grab(self, grab, serial, focus);
            }
            Start::Touch(_) => {
                let touch = self.seat.get_touch().expect("the drag's touch");
                let grab = DragGrab {
                    session: id,
                    start,
                    keep,
                    dropping: false,
                };
                touch.set_grab(self, grab, serial);
            }
        }
    }

    fn drag_motion(
        &mut self,
        id: u64,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        location: Point<f64, Logical>,
        time: u32,
    ) {
        let Some(holding) = self
            .selections
            .drags
            .holding
            .as_mut()
            .filter(|holding| holding.session == id)
        else {
            return;
        };
        holding.location = location;
        let focus = focus.filter(|(surface, _)| surface.is_alive());
        if holding.over.as_ref().map(|over| &over.surface)
            != focus.as_ref().map(|(surface, _)| surface)
        {
            self.drag_leave(id);
        }
        let Some((surface, origin)) = focus else {
            // Nothing under an X11 drag: it finds the drop window there.
            if let Some(DragSource::X11(shared)) = self
                .selections
                .drags
                .session(id)
                .map(|session| &session.source)
            {
                shared.ask(Asked::ShowDrop(true));
            }
            return;
        };
        let local = location - origin;
        let x11_position = self.x11_root_point(location);
        let drags = &mut self.selections.drags;
        if drags
            .holding
            .as_ref()
            .is_some_and(|holding| holding.over.is_some())
        {
            let over = drags
                .holding
                .as_ref()
                .and_then(|holding| holding.over.as_ref());
            for device in over.into_iter().flat_map(|over| &over.devices) {
                device.motion(time, local.x, local.y);
            }
            if let Some(session) = drags.session(id)
                && let Some(target) = &session.x11_target
                && let Some(position) = x11_position
            {
                target.shared.ask(Asked::DragMotion {
                    position,
                    action: session.proposed(),
                });
            }
            return;
        }
        self.drag_enter(id, surface, local, x11_position);
    }

    fn drag_enter(
        &mut self,
        id: u64,
        surface: WlSurface,
        local: Point<f64, Logical>,
        x11_position: Option<(i16, i16)>,
    ) {
        let x11_window = self.x11_window_of_surface(&surface);
        let devices: Vec<WlDataDevice> = self
            .selections
            .data_devices
            .iter()
            .filter(|device| device.id().same_client_as(&surface.id()))
            .cloned()
            .collect();
        let drags = &mut self.selections.drags;
        let Some(session) = drags.session(id) else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        let devices = match (&session.source, x11_window) {
            // Between X11 windows, X11 clients drag among themselves.
            (DragSource::X11(shared), Some(_)) => {
                shared.ask(Asked::ShowDrop(false));
                Vec::new()
            }
            (DragSource::Local(_), Some(_)) => Vec::new(),
            (DragSource::Data(_), Some((window, shared))) => {
                if let Some(position) = x11_position {
                    shared.ask(Asked::DragEnter {
                        window,
                        mime_types: session.mime_types.to_vec(),
                        position,
                        action: session.proposed(),
                    });
                    session.x11_target = Some(X11Target {
                        shared,
                        accepted: false,
                        action: DndAction::empty(),
                    });
                    drags.x11_target = Some(id);
                }
                Vec::new()
            }
            (DragSource::Local(client), None) => {
                let devices: Vec<_> = devices
                    .into_iter()
                    .filter(|device| device.client().is_some_and(|c| c.id() == *client))
                    .collect();
                for device in &devices {
                    device.enter(serial.into(), &surface, local.x, local.y, None);
                }
                devices
            }
            (DragSource::Data(_) | DragSource::X11(_), None) => {
                if let DragSource::X11(shared) = &session.source {
                    shared.ask(Asked::ShowDrop(true));
                    // Entered once the X11 client says what it drags.
                    if session.mime_types.is_empty() {
                        return;
                    }
                }
                for device in &devices {
                    let Some(offer) = device.client().and_then(|client| {
                        client
                            .create_resource::<WlDataOffer, _, State>(
                                &self.display,
                                device.version(),
                                DragOffer {
                                    session: id,
                                    finished: AtomicBool::new(false),
                                },
                            )
                            .ok()
                    }) else {
                        continue;
                    };
                    device.data_offer(&offer);
                    for mime_type in session.mime_types.iter() {
                        offer.offer(mime_type.clone());
                    }
                    if offer.version() >= 3 {
                        offer.source_actions(session.source_actions);
                    }
                    device.enter(serial.into(), &surface, local.x, local.y, Some(&offer));
                    session.offers.push(offer);
                }
                session.renegotiate();
                devices
            }
        };
        if let Some(holding) = self.selections.drags.holding.as_mut() {
            holding.over = Some(Over { surface, devices });
        }
    }

    fn drag_leave(&mut self, id: u64) {
        let drags = &mut self.selections.drags;
        let Some(over) = drags
            .holding
            .as_mut()
            .and_then(|holding| holding.over.take())
        else {
            return;
        };
        for device in &over.devices {
            device.leave();
        }
        let Some(session) = drags.session(id) else {
            return;
        };
        session.offers.clear();
        session.offer_actions = DndAction::empty();
        session.preferred = DndAction::empty();
        let left_x11 = session.x11_target.take();
        if let Some(target) = &left_x11 {
            target.shared.ask(Asked::DragLeave);
        }
        if session.accepted.take().is_some()
            && let Some(source) = session.source()
        {
            source.target(None);
        }
        session.renegotiate();
        if left_x11.is_some() {
            drags.x11_target = None;
        }
    }

    fn drag_let_go(&mut self, id: u64, dropping: bool) {
        let drags = &mut self.selections.drags;
        let Some(holding) = drags.holding.take_if(|holding| holding.session == id) else {
            return;
        };
        let over_nothing = self.surface_under(holding.location).is_none();
        let drags = &mut self.selections.drags;
        let Some(session) = drags.session(id) else {
            return;
        };
        let devices = holding.over.map(|over| over.devices).unwrap_or_default();
        let local = matches!(session.source, DragSource::Local(_));
        let dropped = dropping && (session.takes() || local && !devices.is_empty());
        let taken_by_the_desktop = dropping
            && !dropped
            && over_nothing
            && session
                .mime_types
                .iter()
                .any(|mime_type| mime_type == ROOT_WINDOW_DROP);
        if dropped {
            for device in &devices {
                device.drop();
            }
            if let Some(target) = &session.x11_target {
                target.shared.ask(Asked::DragDrop);
            }
            session.drop_performed();
            session.dropped = true;
        } else {
            if let Some(target) = &session.x11_target {
                target.shared.ask(Asked::DragLeave);
            }
            if taken_by_the_desktop {
                session.drop_performed();
                session.finished();
            } else {
                session.cancelled();
            }
        }
        for device in &devices {
            device.leave();
        }
        if let DragSource::X11(shared) = &session.source {
            shared.ask(Asked::ShowDrop(false));
        }
        if !dropped || local {
            drags.end(id);
        }
        self.drag_ended(dropped || taken_by_the_desktop);
    }

    fn drag_ended(&mut self, taken: bool) {
        if !taken {
            self.play_drag_icon_leaving();
        }
        self.shell.drag_icon = None;
        self.shell.drag_finger = None;
        self.carried = None;
    }

    pub(super) fn drag_source_gone(&mut self, source: &WlDataSource) {
        let of_source = |session: &Session| session.source() == Some(source);
        let held = self
            .selections
            .drags
            .holding
            .as_ref()
            .map(|holding| holding.session);
        if let Some(id) = held
            && self
                .selections
                .drags
                .sessions
                .iter()
                .any(|s| s.id == id && of_source(s))
        {
            self.cancel_drag();
        }
        self.selections
            .drags
            .sessions
            .retain(|session| !of_source(session));
    }

    fn cancel_drag(&mut self) {
        if let Some(pointer) = self.seat.get_pointer()
            && pointer
                .with_grab(|_, grab| grab.is::<DragGrab>())
                .unwrap_or(false)
        {
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
        }
        if let Some(touch) = self.seat.get_touch()
            && touch
                .with_grab(|_, grab| grab.is::<DragGrab>())
                .unwrap_or(false)
        {
            touch.unset_grab(self);
        }
    }
}

impl State {
    pub(crate) fn x11_drag_started(&mut self) {
        let Some(shared) = self.x11_shared() else {
            return;
        };
        if self.selections.drags.holding.is_some() {
            return;
        }
        let of_x11 = |surface: &WlSurface| {
            surface
                .client()
                .and_then(|client| client.get_data::<ClientState>().map(|data| data.xwayland))
                .unwrap_or(false)
        };
        let pointer = self
            .seat
            .get_pointer()
            .filter(|pointer| {
                pointer
                    .with_grab(|_, grab| grab.is::<ClickGrab<State>>())
                    .unwrap_or(false)
            })
            .and_then(|pointer| pointer.grab_start_data())
            .filter(|start| start.focus.as_ref().is_some_and(|(focus, _)| of_x11(focus)));
        let touch = self
            .seat
            .get_touch()
            .filter(|touch| {
                pointer.is_none()
                    && touch
                        .with_grab(|_, grab| grab.is::<TouchDownGrab<State>>())
                        .unwrap_or(false)
            })
            .and_then(|touch| touch.grab_start_data())
            .filter(|start| start.focus.as_ref().is_some_and(|(focus, _)| of_x11(focus)));
        let (from, keep) = match (&pointer, &touch) {
            (Some(start), _) => (start.location, start.focus.clone()),
            (None, Some(start)) => (start.location, start.focus.clone()),
            (None, None) => return,
        };
        self.shell.drag_finger = touch.as_ref().map(|start| (start.slot, from));
        self.menu_press = None;
        let start = match (pointer, touch) {
            (Some(start), _) => Start::Pointer(start),
            (None, Some(start)) => Start::Touch(start),
            (None, None) => return,
        };
        let held = Held {
            source: DragSource::X11(shared),
            mime_types: Arc::from([]),
            source_actions: DndAction::Copy,
            from,
        };
        self.hold_drag(held, start, keep, SERIAL_COUNTER.next_serial());
    }

    pub(crate) fn x11_drag_offered(&mut self, mime_types: Vec<String>, actions: &[DragAction]) {
        let Some(session) = self.selections.drags.held_from_x11() else {
            return;
        };
        session.mime_types = mime_types.into();
        session.source_actions = actions.iter().fold(DndAction::empty(), |all, action| {
            all | dnd_action(Some(*action))
        });
        let Some(holding) = self.selections.drags.holding.as_ref() else {
            return;
        };
        let (id, location) = (holding.session, holding.location);
        if holding.over.is_none() {
            let focus = self.surface_under(location);
            self.drag_motion(id, focus, location, InputTime::now().millis());
        }
    }

    pub(crate) fn x11_drag_actions(&mut self, actions: &[DragAction]) {
        let Some(session) = self.selections.drags.held_from_x11() else {
            return;
        };
        session.source_actions = actions.iter().fold(DndAction::empty(), |all, action| {
            all | dnd_action(Some(*action))
        });
        for offer in session.offers.iter().filter(|offer| offer.version() >= 3) {
            offer.source_actions(session.source_actions);
        }
        session.renegotiate();
    }

    pub(crate) fn x11_drag_status(&mut self, accepted: bool, action: Option<DragAction>) {
        let Some(session) = self.selections.drags.of_x11_target() else {
            return;
        };
        let Some(target) = &mut session.x11_target else {
            return;
        };
        target.accepted = accepted;
        target.action = dnd_action(action);
        // XDND says no more than that it takes some type.
        let accepted = accepted
            .then(|| session.mime_types.first().cloned())
            .flatten();
        if accepted != session.accepted {
            if let Some(source) = session.source() {
                source.target(accepted.clone());
            }
            session.accepted = accepted;
        }
        session.renegotiate();
    }

    pub(crate) fn x11_drag_finished(&mut self, accepted: bool, action: Option<DragAction>) {
        let drags = &mut self.selections.drags;
        let Some(session) = drags.of_x11_target() else {
            return;
        };
        if !session.dropped {
            return;
        }
        let id = session.id;
        let action = dnd_action(action);
        if accepted && !action.is_empty() && action != session.chosen {
            session.chosen = action;
            if let Some(source) = session.source().filter(|source| source.version() >= 3) {
                source.action(action);
            }
        }
        if accepted {
            session.finished();
        } else {
            session.cancelled();
        }
        drags.end(id);
    }

    pub(crate) fn x11_drag_wanted(&mut self, mime_type: String, fd: OwnedFd) {
        if let Some(session) = self.selections.drags.of_x11_target() {
            session.send(mime_type, fd);
        }
    }

    pub(crate) fn x11_drag_target_gone(&mut self) {
        let drags = &mut self.selections.drags;
        let Some(session) = drags.of_x11_target() else {
            return;
        };
        let id = session.id;
        session.x11_target = None;
        if session.dropped {
            session.cancelled();
            drags.end(id);
            return;
        }
        if session.accepted.take().is_some()
            && let Some(source) = session.source()
        {
            source.target(None);
        }
        session.renegotiate();
        drags.x11_target = None;
    }

    pub(crate) fn x11_drag_gone(&mut self) {
        if self.selections.drags.held_from_x11().is_some() {
            self.cancel_drag();
        }
    }
}

/// A drag offer, which works while its drag is over its client, and once
/// let go there until finished.
#[derive(Debug)]
pub struct DragOffer {
    session: u64,
    finished: AtomicBool,
}

impl Dispatch2<WlDataOffer, State> for DragOffer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WlDataOffer,
        request: wl_data_offer::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if self.finished.load(Ordering::Relaxed)
            && !matches!(request, wl_data_offer::Request::Destroy)
        {
            resource.post_error(wl_data_offer::Error::InvalidFinish, "the offer is finished");
            return;
        }
        match request {
            wl_data_offer::Request::Accept {
                serial: _,
                mime_type,
            } => {
                let Some(session) = state.selections.drags.of_offer(self, resource) else {
                    return;
                };
                let accepted = mime_type.filter(|mime_type| session.mime_types.contains(mime_type));
                if accepted != session.accepted {
                    if let Some(source) = session.source() {
                        source.target(accepted.clone());
                    }
                    session.accepted = accepted;
                }
            }
            wl_data_offer::Request::Receive { mime_type, fd } => {
                let Some(session) = state.selections.drags.of_offer(self, resource) else {
                    return;
                };
                session.send(mime_type, fd);
            }
            wl_data_offer::Request::SetActions {
                dnd_actions,
                preferred_action,
            } => {
                let WEnum::Value(actions) = dnd_actions else {
                    resource.post_error(
                        wl_data_offer::Error::InvalidActionMask,
                        "unknown drag actions",
                    );
                    return;
                };
                let preferred = match preferred_action {
                    WEnum::Value(preferred)
                        if preferred.bits().count_ones() <= 1
                            && ACTIONS.contains(preferred)
                            && actions.contains(preferred) =>
                    {
                        preferred
                    }
                    _ => {
                        resource.post_error(
                            wl_data_offer::Error::InvalidAction,
                            "the preferred action is not one of the actions",
                        );
                        return;
                    }
                };
                let Some(session) = state.selections.drags.of_offer(self, resource) else {
                    return;
                };
                // Once dropped, only an asked action is still chosen.
                if session.dropped {
                    if session.chosen != DndAction::Ask {
                        return;
                    }
                    if !session.source_actions.contains(preferred) {
                        resource.post_error(
                            wl_data_offer::Error::InvalidAction,
                            "the preferred action is not one the source has",
                        );
                        return;
                    }
                }
                session.offer_actions = actions;
                session.preferred = preferred;
                session.renegotiate();
            }
            wl_data_offer::Request::Finish => {
                let drags = &mut state.selections.drags;
                let Some(session) = drags.session(self.session) else {
                    return;
                };
                if !session.offers.contains(resource)
                    || !session.dropped
                    || session.accepted.is_none()
                    || session.chosen.is_empty()
                {
                    resource.post_error(
                        wl_data_offer::Error::InvalidFinish,
                        "only a drop taken with a type and an action is finished",
                    );
                    return;
                }
                self.finished.store(true, Ordering::Relaxed);
                session.finished();
                drags.end(self.session);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlDataOffer) {
        if self.finished.load(Ordering::Relaxed) {
            return;
        }
        let drags = &mut state.selections.drags;
        let Some(session) = drags.of_offer(self, resource) else {
            return;
        };
        session.offers.retain(|offer| offer != resource);
        if !session.dropped || !session.offers.is_empty() {
            return;
        }
        if resource.version() < 3 {
            session.finished();
        } else {
            session.cancelled();
        }
        drags.end(self.session);
    }
}

enum Start {
    Pointer(PointerStart<State>),
    Touch(TouchStart<State>),
}

/// The pointer or finger holding a drag, until it is let go of.
pub struct DragGrab {
    session: u64,
    start: Start,
    keep: Option<(WlSurface, Point<f64, Logical>)>,
    dropping: bool,
}

impl PointerGrab<State> for DragGrab {
    fn motion(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(state, self.keep.clone(), event);
        state.drag_motion(self.session, focus, event.location, event.time.millis());
    }

    fn relative_motion(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(state, self.keep.clone(), event);
    }

    fn button(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(state, event);
        if handle.current_pressed().is_empty() {
            self.dropping = true;
            handle.unset_grab(self, state, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        details: AxisFrame,
    ) {
        handle.axis(state, details);
    }

    fn frame(&mut self, state: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        handle.frame(state);
    }

    fn gesture_swipe_begin(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(state, event);
    }

    fn gesture_swipe_update(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(state, event);
    }

    fn gesture_swipe_end(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(state, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(state, event);
    }

    fn gesture_pinch_update(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(state, event);
    }

    fn gesture_pinch_end(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(state, event);
    }

    fn gesture_hold_begin(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(state, event);
    }

    fn gesture_hold_end(
        &mut self,
        state: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(state, event);
    }

    fn start_data(&self) -> &PointerStart<State> {
        match &self.start {
            Start::Pointer(start) => start,
            Start::Touch(_) => unreachable!("a finger's drag is held by the pointer"),
        }
    }

    fn unset(&mut self, state: &mut State) {
        state.drag_let_go(self.session, self.dropping);
    }
}

impl TouchGrab<State> for DragGrab {
    fn down(
        &mut self,
        _state: &mut State,
        _handle: &mut TouchInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        _event: &DownEvent,
    ) {
    }

    fn up(&mut self, state: &mut State, handle: &mut TouchInnerHandle<'_, State>, event: &UpEvent) {
        if event.slot != TouchGrab::start_data(self).slot {
            return;
        }
        if self.keep.is_some() {
            handle.up(state, event);
        }
        self.dropping = true;
        handle.unset_grab(self, state);
    }

    fn motion(
        &mut self,
        state: &mut State,
        handle: &mut TouchInnerHandle<'_, State>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &TouchMotionEvent,
    ) {
        if event.slot != TouchGrab::start_data(self).slot {
            return;
        }
        if self.keep.is_some() {
            handle.motion(state, self.keep.clone(), event);
        }
        state.drag_motion(self.session, focus, event.location, event.time.millis());
    }

    fn frame(&mut self, state: &mut State, handle: &mut TouchInnerHandle<'_, State>) {
        handle.frame(state);
    }

    fn cancel(&mut self, state: &mut State, handle: &mut TouchInnerHandle<'_, State>) {
        handle.unset_grab(self, state);
    }

    fn shape(
        &mut self,
        _state: &mut State,
        _handle: &mut TouchInnerHandle<'_, State>,
        _event: &ShapeEvent,
    ) {
    }

    fn orientation(
        &mut self,
        _state: &mut State,
        _handle: &mut TouchInnerHandle<'_, State>,
        _event: &OrientationEvent,
    ) {
    }

    fn start_data(&self) -> &TouchStart<State> {
        match &self.start {
            Start::Touch(start) => start,
            Start::Pointer(_) => unreachable!("a pointer's drag is held by a finger"),
        }
    }

    fn unset(&mut self, state: &mut State) {
        state.drag_let_go(self.session, self.dropping);
    }
}
