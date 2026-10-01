//! meridian-input-capture-v1: the keyboard and pointer taken from the
//! session for the input capture portal, once the pointer crosses a barrier
//! at the edge of the layout, and sent to its app over EIS until it gives
//! them back, as an app sharing them with another computer does.

use std::{
    collections::{HashMap, HashSet},
    os::{fd::AsFd, unix::net::UnixStream},
};

use reis::{
    calloop::{EisRequestSource, EisRequestSourceEvent},
    eis::{self, device::DeviceType, keyboard::KeymapType},
    enumflags2::BitFlags,
    request::{Connection, Device, DeviceCapability, EisRequest, Seat},
};
use smithay::{
    backend::input::InputTime,
    input::pointer::AxisFrame,
    reexports::{
        calloop::{PostAction, RegistrationToken},
        wayland_server::{Client, DataInit, DisplayHandle, New, WEnum, backend::ClientId},
    },
    utils::{Logical, Point, Rectangle},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{
    eis::keymap,
    protocols::input_capture::{
        meridian_input_capture_session_v1::{self, MeridianInputCaptureSessionV1},
        meridian_input_capture_v1::{self, Capability, MeridianInputCaptureV1},
    },
    security::unsandboxed,
    shell::output_area,
    state::State,
};

#[derive(Debug, Default)]
pub struct InputCapture {
    sessions: HashMap<SessionId, Session>,
    next: u64,
    last_activation: u32,
    active: Option<(SessionId, u32)>,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
}

impl InputCapture {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, MeridianInputCaptureV1, _>(1, ManagerGlobal);
        Self::default()
    }

    /// Whether the input is taken for a session.
    pub fn taken(&self) -> bool {
        self.active.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SessionId(u64);

#[derive(Debug)]
struct Session {
    resource: MeridianInputCaptureSessionV1,
    capabilities: Capability,
    /// Given since the barriers were last committed.
    pending: Vec<Asked>,
    barriers: Vec<Barrier>,
    enabled: bool,
    receivers: Vec<Receiver>,
}

type Asked = (u32, Point<i32, Logical>, Point<i32, Logical>);

#[derive(Debug, Clone, Copy)]
struct Barrier {
    id: u32,
    at: i32,
    span: (i32, i32),
    vertical: bool,
}

impl Barrier {
    fn crossed(&self, from: Point<f64, Logical>, to: Point<f64, Logical>) -> bool {
        let along_across = |point: Point<f64, Logical>| {
            if self.vertical {
                (point.y, point.x)
            } else {
                (point.x, point.y)
            }
        };
        let ((from_along, from_across), (to_along, to_across)) =
            (along_across(from), along_across(to));
        let line = f64::from(self.at);
        if (from_across < line) == (to_across < line) {
            return false;
        }
        let share = (line - from_across) / (to_across - from_across);
        let met = from_along + (to_along - from_along) * share;
        met >= f64::from(self.span.0) && met < f64::from(self.span.1) + 1.0
    }
}

fn barrier(
    id: u32,
    a: Point<i32, Logical>,
    b: Point<i32, Logical>,
    outputs: &[Rectangle<i32, Logical>],
) -> Option<Barrier> {
    let free =
        |strip: Rectangle<i32, Logical>| !outputs.iter().any(|output| output.overlaps(strip));
    let on_edge = |vertical: bool| {
        let (at, span) = if vertical {
            (a.x, (a.y.min(b.y), a.y.max(b.y)))
        } else {
            (a.y, (a.x.min(b.x), a.x.max(b.x)))
        };
        let length = span.1 - span.0 + 1;
        let strip = |at: i32| {
            if vertical {
                Rectangle::new((at, span.0).into(), (1, length).into())
            } else {
                Rectangle::new((span.0, at).into(), (length, 1).into())
            }
        };
        let fits = outputs.iter().any(|output| {
            let (start, size, from, extent) = if vertical {
                (output.loc.x, output.size.w, output.loc.y, output.size.h)
            } else {
                (output.loc.y, output.size.h, output.loc.x, output.size.w)
            };
            let within = span.0 >= from && span.1 < from + extent;
            let outside = if at == start {
                strip(at - 1)
            } else if at == start + size {
                strip(at)
            } else {
                return false;
            };
            within && free(outside)
        });
        fits.then_some(Barrier {
            id,
            at,
            span,
            vertical,
        })
    };
    let vertical = (a.x == b.x).then(|| on_edge(true)).flatten();
    vertical.or_else(|| (a.y == b.y).then(|| on_edge(false)).flatten())
}

#[derive(Debug)]
struct Receiver {
    id: u64,
    token: RegistrationToken,
    connection: Option<Connection>,
    seat: Option<Seat>,
    devices: Vec<Device>,
}

impl State {
    pub(crate) fn cross_barriers(
        &mut self,
        from: Point<f64, Logical>,
        to: Point<f64, Logical>,
    ) -> bool {
        if self.input_capture.taken() || self.locked() {
            return false;
        }
        let crossed = self
            .input_capture
            .sessions
            .iter()
            .filter(|(_, session)| session.enabled)
            .find_map(|(id, session)| {
                let barrier = session
                    .barriers
                    .iter()
                    .find(|barrier| barrier.crossed(from, to))?;
                Some((*id, barrier.id))
            });
        let Some((session, barrier)) = crossed else {
            return false;
        };
        let capture = &mut self.input_capture;
        capture.last_activation = capture.last_activation.wrapping_add(1).max(1);
        let activation = capture.last_activation;
        capture.active = Some((session, activation));
        let at = self.shell.pointer;
        if let Some(session) = self.input_capture.sessions.get(&session) {
            for receiver in &session.receivers {
                for device in &receiver.devices {
                    device.start_emulating(activation);
                }
                flush(receiver);
            }
            session.resource.activated(activation, barrier, at.x, at.y);
        }
        self.shell.cursor.set_away(true);
        self.repoint(InputTime::now());
        self.queue_frame();
        true
    }

    pub(crate) fn give_input_back(&mut self, at: Option<Point<f64, Logical>>) {
        let Some((session, activation)) = self.input_capture.active.take() else {
            return;
        };
        let keys = std::mem::take(&mut self.input_capture.keys);
        let buttons = std::mem::take(&mut self.input_capture.buttons);
        let now = InputTime::now().micros();
        if let Some(session) = self.input_capture.sessions.get(&session) {
            for receiver in &session.receivers {
                for device in &receiver.devices {
                    let mut sent = false;
                    if let Some(keyboard) = device.interface::<eis::Keyboard>() {
                        for &key in &keys {
                            keyboard.key(key, eis::keyboard::KeyState::Released);
                            sent = true;
                        }
                    }
                    if let Some(button) = device.interface::<eis::Button>() {
                        for &pressed in &buttons {
                            button.button(pressed, eis::button::ButtonState::Released);
                            sent = true;
                        }
                    }
                    if sent {
                        device.frame(now);
                    }
                    device.stop_emulating();
                }
                flush(receiver);
            }
        }
        if let Some(at) = at {
            let bounds = self.layout_bounds().to_f64();
            self.shell.pointer = Point::from((
                at.x.clamp(bounds.loc.x, bounds.loc.x + bounds.size.w - 1.0),
                at.y.clamp(bounds.loc.y, bounds.loc.y + bounds.size.h - 1.0),
            ));
        }
        let pointer = self.shell.pointer;
        if let Some(session) = self.input_capture.sessions.get(&session) {
            session
                .resource
                .deactivated(activation, pointer.x, pointer.y);
        }
        self.shell.cursor.set_away(false);
        self.repoint(InputTime::now());
        self.queue_frame();
    }

    pub(crate) fn input_capture_outputs_changed(&mut self) {
        self.give_input_back(None);
        for session in self.input_capture.sessions.values_mut() {
            if session.enabled || !session.barriers.is_empty() {
                session.enabled = false;
                session.barriers.clear();
                session.resource.disabled();
            }
        }
    }

    pub(crate) fn capture_motion(&mut self, delta: Point<f64, Logical>, time: InputTime) -> bool {
        self.send_captured(time, |device| {
            let pointer = device.interface::<eis::Pointer>()?;
            pointer.motion_relative(delta.x as f32, delta.y as f32);
            Some(())
        })
    }

    pub(crate) fn capture_button(&mut self, button: u32, pressed: bool, time: InputTime) -> bool {
        let capture = &mut self.input_capture;
        let ours = if pressed {
            capture.taken() && capture.buttons.insert(button)
        } else {
            capture.buttons.remove(&button)
        };
        if !ours {
            return capture.taken();
        }
        let state = if pressed {
            eis::button::ButtonState::Press
        } else {
            eis::button::ButtonState::Released
        };
        self.send_captured(time, |device| {
            device.interface::<eis::Button>()?.button(button, state);
            Some(())
        })
    }

    pub(crate) fn capture_scroll(&mut self, frame: &AxisFrame) -> bool {
        let frame = *frame;
        self.send_captured(frame.time, |device| {
            let scroll = device.interface::<eis::Scroll>()?;
            match frame.v120 {
                Some((x, y)) => scroll.scroll_discrete(x, y),
                None if frame.axis != (0.0, 0.0) => {
                    scroll.scroll(frame.axis.0 as f32, frame.axis.1 as f32);
                }
                None => {}
            }
            if frame.stop.0 || frame.stop.1 {
                scroll.scroll_stop(u32::from(frame.stop.0), u32::from(frame.stop.1), 0);
            }
            Some(())
        })
    }

    pub(crate) fn capture_key(&mut self, key: u32, pressed: bool, time: InputTime) {
        let capture = &mut self.input_capture;
        let ours = if pressed {
            capture.taken() && capture.keys.insert(key)
        } else {
            capture.keys.remove(&key)
        };
        if !ours {
            return;
        }
        let state = if pressed {
            eis::keyboard::KeyState::Press
        } else {
            eis::keyboard::KeyState::Released
        };
        self.send_captured(time, |device| {
            device.interface::<eis::Keyboard>()?.key(key, state);
            Some(())
        });
    }

    fn send_captured(&self, time: InputTime, send: impl Fn(&Device) -> Option<()>) -> bool {
        let Some((session, _)) = self.input_capture.active else {
            return false;
        };
        if let Some(session) = self.input_capture.sessions.get(&session) {
            for receiver in &session.receivers {
                for device in &receiver.devices {
                    if send(device).is_some() {
                        device.frame(time.micros());
                    }
                }
                flush(receiver);
            }
        }
        true
    }

    fn commit_barriers(&mut self, id: SessionId) {
        if self
            .input_capture
            .active
            .is_some_and(|(active, _)| active == id)
        {
            self.give_input_back(None);
        }
        let outputs: Vec<Rectangle<i32, Logical>> =
            self.shell.outputs.iter().map(output_area).collect();
        let Some(session) = self.input_capture.sessions.get_mut(&id) else {
            return;
        };
        session.enabled = false;
        session.barriers.clear();
        for (barrier_id, a, b) in std::mem::take(&mut session.pending) {
            match barrier(barrier_id, a, b, &outputs) {
                Some(barrier) => session.barriers.push(barrier),
                None => session.resource.barrier_refused(barrier_id),
            }
        }
        session.resource.barriers_done();
    }

    fn disable_capture(&mut self, id: SessionId) {
        if self
            .input_capture
            .active
            .is_some_and(|(active, _)| active == id)
        {
            self.give_input_back(None);
        }
        if let Some(session) = self.input_capture.sessions.get_mut(&id) {
            session.enabled = false;
        }
    }

    fn release_capture(&mut self, id: SessionId, activation: u32, at: Option<Point<f64, Logical>>) {
        if self.input_capture.active == Some((id, activation)) {
            self.give_input_back(at);
        }
    }

    fn capture_connect(&mut self, session: SessionId) {
        let Some(resource) = self
            .input_capture
            .sessions
            .get(&session)
            .map(|held| held.resource.clone())
        else {
            return;
        };
        let made = UnixStream::pair()
            .and_then(|(ours, theirs)| eis::Context::new(ours).map(|context| (context, theirs)));
        let Ok((context, theirs)) = made else {
            resource.failed();
            return;
        };
        self.input_capture.next += 1;
        let id = self.input_capture.next;
        let inserted =
            self.loop_handle.insert_source(
                EisRequestSource::new(context, 1),
                move |event, connection, state| {
                    Ok(state.receiver_event(session, id, connection, event))
                },
            );
        let Ok(token) = inserted else {
            resource.failed();
            return;
        };
        if let Some(held) = self.input_capture.sessions.get_mut(&session) {
            held.receivers.push(Receiver {
                id,
                token,
                connection: None,
                seat: None,
                devices: Vec::new(),
            });
        }
        resource.connection(theirs.as_fd());
    }

    fn receiver_event(
        &mut self,
        session: SessionId,
        id: u64,
        connection: &mut Connection,
        event: Result<EisRequestSourceEvent, reis::Error>,
    ) -> PostAction {
        let keep = match event {
            Ok(EisRequestSourceEvent::Connected) => {
                self.receiver_connected(session, id, connection)
            }
            Ok(EisRequestSourceEvent::Request(EisRequest::Disconnect)) => false,
            Ok(EisRequestSourceEvent::Request(EisRequest::Bind(bind))) => {
                self.receiver_bound(session, id, bind.capabilities);
                true
            }
            Ok(EisRequestSourceEvent::Request(_)) => true,
            Err(error) => {
                tracing::debug!("an input capture client was dropped: {error}");
                false
            }
        };
        if keep {
            let _ = connection.flush();
            return PostAction::Continue;
        }
        if let Some(held) = self.input_capture.sessions.get_mut(&session) {
            held.receivers.retain(|receiver| receiver.id != id);
        }
        PostAction::Remove
    }

    fn receiver_connected(&mut self, session: SessionId, id: u64, connection: &Connection) -> bool {
        if connection.context_type() != eis::handshake::ContextType::Receiver {
            connection.disconnected(
                eis::connection::DisconnectReason::Mode,
                Some("only receivers are let in"),
            );
            return false;
        }
        let Some(held) = self.input_capture.sessions.get_mut(&session) else {
            return false;
        };
        let mut offered = BitFlags::empty();
        if held.capabilities.contains(Capability::Pointer) {
            offered |=
                DeviceCapability::Pointer | DeviceCapability::Button | DeviceCapability::Scroll;
        }
        if held.capabilities.contains(Capability::Keyboard) {
            offered |= DeviceCapability::Keyboard;
        }
        let Some(receiver) = held.receivers.iter_mut().find(|receiver| receiver.id == id) else {
            return false;
        };
        receiver.seat = Some(connection.add_seat(Some("default"), offered));
        receiver.connection = Some(connection.clone());
        true
    }

    fn receiver_bound(&mut self, session: SessionId, id: u64, bound: BitFlags<DeviceCapability>) {
        let keymap = keymap(self);
        let active = self
            .input_capture
            .active
            .filter(|(active, _)| *active == session)
            .map(|(_, activation)| activation);
        let Some(receiver) = self
            .input_capture
            .sessions
            .get_mut(&session)
            .and_then(|held| held.receivers.iter_mut().find(|receiver| receiver.id == id))
        else {
            return;
        };
        for device in receiver.devices.drain(..) {
            device.remove();
        }
        let Some(seat) = &receiver.seat else {
            return;
        };
        let pointer = bound
            & (DeviceCapability::Pointer | DeviceCapability::Button | DeviceCapability::Scroll);
        let mut kinds = Vec::new();
        if !pointer.is_empty() {
            kinds.push(("meridian pointer", pointer));
        }
        if bound.contains(DeviceCapability::Keyboard) {
            kinds.push(("meridian keyboard", DeviceCapability::Keyboard.into()));
        }
        for (name, capabilities) in kinds {
            let device = seat.add_device(Some(name), DeviceType::Virtual, capabilities, |device| {
                if let (Some(keyboard), Some(keymap)) =
                    (device.interface::<eis::Keyboard>(), &keymap)
                {
                    let _ = keymap.with_fd(false, |fd, size| {
                        keyboard.keymap(KeymapType::Xkb, u32::try_from(size).unwrap_or(0), fd);
                    });
                }
            });
            device.resumed();
            if let Some(activation) = active {
                device.start_emulating(activation);
            }
            receiver.devices.push(device);
        }
        flush(receiver);
    }

    fn end_capture_session(&mut self, id: SessionId) {
        if self
            .input_capture
            .active
            .is_some_and(|(active, _)| active == id)
        {
            self.give_input_back(None);
        }
        if let Some(session) = self.input_capture.sessions.remove(&id) {
            for receiver in session.receivers {
                for device in &receiver.devices {
                    device.remove();
                }
                if let Some(connection) = &receiver.connection {
                    connection.disconnected(eis::connection::DisconnectReason::Disconnected, None);
                    let _ = connection.flush();
                }
                self.loop_handle.remove(receiver.token);
            }
        }
    }
}

fn flush(receiver: &Receiver) {
    if let Some(connection) = &receiver.connection {
        let _ = connection.flush();
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<MeridianInputCaptureV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianInputCaptureV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<MeridianInputCaptureV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianInputCaptureV1,
        request: meridian_input_capture_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_input_capture_v1::Request::CreateSession { id, capabilities } = request {
            let capabilities = match capabilities {
                WEnum::Value(capabilities) => capabilities,
                WEnum::Unknown(bits) => Capability::from_bits_truncate(bits),
            };
            state.input_capture.next += 1;
            let session = SessionId(state.input_capture.next);
            let resource = data_init.init(id, session);
            state.input_capture.sessions.insert(
                session,
                Session {
                    resource,
                    capabilities,
                    pending: Vec::new(),
                    barriers: Vec::new(),
                    enabled: false,
                    receivers: Vec::new(),
                },
            );
        }
    }
}

impl Dispatch2<MeridianInputCaptureSessionV1, State> for SessionId {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianInputCaptureSessionV1,
        request: meridian_input_capture_session_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use meridian_input_capture_session_v1::Request;
        match request {
            Request::Barrier {
                barrier_id,
                x1,
                y1,
                x2,
                y2,
            } => {
                if let Some(session) = state.input_capture.sessions.get_mut(self) {
                    session
                        .pending
                        .push((barrier_id, (x1, y1).into(), (x2, y2).into()));
                }
            }
            Request::CommitBarriers => state.commit_barriers(*self),
            Request::Enable => {
                if let Some(session) = state.input_capture.sessions.get_mut(self) {
                    session.enabled = true;
                }
            }
            Request::Disable => state.disable_capture(*self),
            Request::Release { activation_id } => state.release_capture(*self, activation_id, None),
            Request::ReleaseAt {
                activation_id,
                x,
                y,
            } => {
                state.release_capture(*self, activation_id, Some((x, y).into()));
            }
            Request::Connect => state.capture_connect(*self),
            _ => {}
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        _resource: &MeridianInputCaptureSessionV1,
    ) {
        state.end_capture_session(*self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outputs() -> Vec<Rectangle<i32, Logical>> {
        vec![
            Rectangle::new((0, 0).into(), (1920, 1080).into()),
            Rectangle::new((1920, 0).into(), (1920, 1080).into()),
        ]
    }

    fn valid(a: (i32, i32), b: (i32, i32)) -> bool {
        barrier(1, a.into(), b.into(), &outputs()).is_some()
    }

    #[test]
    fn barriers_lie_on_the_outer_edges_of_one_output() {
        assert!(valid((0, 0), (1919, 0)));
        assert!(valid((0, 1080), (1919, 1080)));
        assert!(valid((1920, 0), (3839, 0)));
        assert!(valid((0, 0), (0, 1079)));
        assert!(valid((3840, 0), (3840, 1079)));
    }

    #[test]
    fn barriers_between_outputs_across_them_or_off_them_are_refused() {
        assert!(!valid((1920, 0), (1920, 1079)));
        assert!(!valid((0, 0), (3839, 0)));
        assert!(!valid((0, 0), (0, 1080)));
        assert!(!valid((0, 500), (1919, 500)));
        assert!(!valid((0, 0), (10, 10)));
    }

    #[test]
    fn crossing_the_right_edge_crosses_its_barrier() {
        let edge = barrier(1, (3840, 0).into(), (3840, 1079).into(), &outputs()).unwrap();
        assert!(edge.crossed((3839.0, 500.0).into(), (3845.0, 502.0).into()));
        assert!(!edge.crossed((3839.0, 500.0).into(), (3830.0, 502.0).into()));
        let short = barrier(1, (3840, 0).into(), (3840, 99).into(), &outputs()).unwrap();
        assert!(!short.crossed((3839.0, 500.0).into(), (3845.0, 502.0).into()));
    }
}
