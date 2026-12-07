//! Input emulation for the clients the remote desktop portal lets in. The
//! `meridian_eis_v1` global hands out EIS connections from sessions, so what a
//! connection may do is what its session was granted, and it all ends with
//! the session.

use std::{
    collections::{HashMap, HashSet},
    os::{fd::AsFd, unix::net::UnixStream},
};

use calloop::{PostAction, RegistrationToken};
use reis::{
    calloop::{EisRequestSource, EisRequestSourceEvent},
    eis::{self, device::DeviceType, keyboard::KeymapType},
    enumflags2::BitFlags,
    request::{Connection, Device as EisDevice, DeviceCapability, EisRequest, Seat},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, WEnum};

use crate::{
    control::KeyAction,
    dispatch::{Binds, Requests},
    geometry::{Logical, Point, Rectangle},
    keyboard::KeyOrigin,
    protocols::eis::{
        meridian_eis_session_v1::{self, MeridianEisSessionV1},
        meridian_eis_v1::{self, Capability, MeridianEisV1},
    },
    seat::{
        events::{Axis, AxisFrame, AxisSource, ButtonState, InputTime, KeyState},
        keyboard::{Keycode, KeymapFile, Keysym},
    },
    security::unsandboxed,
    shell::output_area,
    state::State,
};

const VERSION: u32 = 1;
pub(crate) const DETENT: f64 = 15.0;
// Linux input-event-codes.h KEY_MAX (0x2ff); adding the XKB +8 offset stays
// within u32 and rejects out-of-range evdev keycodes.
const MAX_EVDEV_KEY: u32 = 0x2ff;
// Exceeds physical key rollover while preventing a remote client from growing
// per-device held key state without bound.
const MAX_HELD_KEYS: usize = 64;
// Matches MAX_HELD_KEYS so remote keysym tracking stays bounded per device.
const MAX_HELD_KEYSYMS: usize = 64;
// Covers multi-button mice and tablets while bounding per-device button sets.
const MAX_HELD_BUTTONS: usize = 32;
// Exceeds multi-touch hardware limits while bounding per-device touch state.
const MAX_HELD_FINGERS: usize = 32;

fn evdev_keycode(key: u32) -> Option<Keycode> {
    if key > MAX_EVDEV_KEY {
        return None;
    }
    key.checked_add(8).map(Keycode::new)
}

fn track_press(held: &mut HashSet<u32>, code: u32, pressed: bool, limit: usize) -> bool {
    if pressed {
        held.len() < limit && held.insert(code)
    } else {
        held.remove(&code)
    }
}

#[derive(Debug, Default)]
pub struct Eis {
    sessions: HashMap<SessionId, Session>,
    next: u64,
    next_finger: u32,
}

impl Eis {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, MeridianEisV1, _>(VERSION, ManagerGlobal);
        Self {
            next_finger: 0x1_0000,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SessionId(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConnectionId(u64);

#[derive(Debug)]
struct Session {
    resource: MeridianEisSessionV1,
    capabilities: Capability,
    targets: Vec<Target>,
    connections: Vec<Connected>,
}

#[derive(Debug)]
struct Target {
    shared: Shared,
    mapping_id: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Shared {
    Output(String),
    Toplevel(String),
}

#[derive(Debug)]
struct Connected {
    id: ConnectionId,
    token: RegistrationToken,
    connection: Option<Connection>,
    seat: Option<Seat>,
    bound: BitFlags<DeviceCapability>,
    devices: Vec<Device>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Relative,
    Outputs,
    Window,
    Keyboard,
    Text,
}

#[derive(Debug)]
struct Region {
    area: Rectangle<i32, Logical>,
    scale: f64,
    mapping: String,
}

#[derive(Debug)]
struct Device {
    device: EisDevice,
    kind: Kind,
    window: Option<String>,
    size: (i32, i32),
    origin: Point<i32, Logical>,
    keys: HashSet<u32>,
    keysyms: HashSet<u32>,
    buttons: HashSet<u32>,
    fingers: HashMap<u32, u32>,
    /// A finger changed since the last frame.
    touched: bool,
}

impl Device {
    fn holds_nothing(&self) -> bool {
        self.keys.is_empty()
            && self.keysyms.is_empty()
            && self.buttons.is_empty()
            && self.fingers.is_empty()
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianEisV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianEisV1>,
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

impl Requests<MeridianEisV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianEisV1,
        request: meridian_eis_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_eis_v1::Request::CreateSession { id, capabilities } = request {
            let capabilities = match capabilities {
                WEnum::Value(capabilities) => capabilities,
                WEnum::Unknown(bits) => Capability::from_bits_truncate(bits),
            };
            state.eis.next += 1;
            let session = SessionId(state.eis.next);
            let resource = data_init.init(id, session);
            state.eis.sessions.insert(
                session,
                Session {
                    resource,
                    capabilities,
                    targets: Vec::new(),
                    connections: Vec::new(),
                },
            );
            // From the start, not from the first device: a client only
            // gets touch once it has seen the seat offer it, and the first
            // finger would come before that.
            if capabilities.contains(Capability::Touchscreen) {
                state.add_touchscreen();
            }
        }
    }
}

impl Requests<MeridianEisSessionV1> for SessionId {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianEisSessionV1,
        request: meridian_eis_session_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let Some(session) = state.eis.sessions.get_mut(self) else {
            return;
        };
        match request {
            meridian_eis_session_v1::Request::AddOutput { name, mapping_id } => {
                session.targets.push(Target {
                    shared: Shared::Output(name),
                    mapping_id,
                });
            }
            meridian_eis_session_v1::Request::AddToplevel {
                identifier,
                mapping_id,
            } => session.targets.push(Target {
                shared: Shared::Toplevel(identifier),
                mapping_id,
            }),
            meridian_eis_session_v1::Request::Connect => state.eis_connect(*self),
            _ => {}
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: wayland_server::backend::ClientId,
        _resource: &MeridianEisSessionV1,
    ) {
        if let Some(session) = state.eis.sessions.remove(self) {
            for connected in session.connections {
                state.eis_drop(connected);
            }
            if session.capabilities.contains(Capability::Touchscreen) {
                state.remove_touchscreen();
            }
        }
    }
}

/// The keymap keys are pressed through, so a client can tell which keys
/// make the symbols it wants.
pub(crate) fn keymap(state: &State) -> Option<KeymapFile> {
    KeymapFile::new(state.seat.keyboard.keymap())
        .inspect_err(|error| tracing::warn!("no keymap for remote control: {error}"))
        .ok()
}

pub(crate) fn open_connection(
    loop_handle: &calloop::LoopHandle<'static, State>,
    mut on_event: impl FnMut(
        Result<EisRequestSourceEvent, reis::Error>,
        &mut Connection,
        &mut State,
    ) -> PostAction
    + 'static,
) -> Option<(RegistrationToken, UnixStream)> {
    let (ours, theirs) = UnixStream::pair().ok()?;
    let context = eis::Context::new(ours).ok()?;
    let token = loop_handle
        .insert_source(
            EisRequestSource::new(context, 1),
            move |event, connection, state| Ok(on_event(event, connection, state)),
        )
        .ok()?;
    Some((token, theirs))
}

impl State {
    fn eis_connect(&mut self, session: SessionId) {
        let Some(resource) = self
            .eis
            .sessions
            .get(&session)
            .map(|held| held.resource.clone())
        else {
            return;
        };
        self.eis.next += 1;
        let id = ConnectionId(self.eis.next);
        let Some((token, theirs)) =
            open_connection(&self.loop_handle, move |event, connection, state| {
                state.eis_event(session, id, connection, event)
            })
        else {
            resource.failed();
            return;
        };
        if let Some(held) = self.eis.sessions.get_mut(&session) {
            held.connections.push(Connected {
                id,
                token,
                connection: None,
                seat: None,
                bound: BitFlags::empty(),
                devices: Vec::new(),
            });
        }
        resource.connection(theirs.as_fd());
    }

    fn eis_event(
        &mut self,
        session: SessionId,
        id: ConnectionId,
        connection: &mut Connection,
        event: Result<EisRequestSourceEvent, reis::Error>,
    ) -> PostAction {
        let keep = match event {
            Ok(EisRequestSourceEvent::Connected) => self.eis_connected(session, id, connection),
            Ok(EisRequestSourceEvent::Request(EisRequest::Disconnect)) => false,
            Ok(EisRequestSourceEvent::Request(request)) => {
                self.eis_request(session, id, request);
                true
            }
            Err(error) => {
                tracing::debug!("an EIS client was dropped: {error}");
                false
            }
        };
        if keep {
            let _ = connection.flush();
            return PostAction::Continue;
        }
        if let Some(held) = self.eis.sessions.get_mut(&session)
            && let Some(index) = held.connections.iter().position(|held| held.id == id)
        {
            let mut connected = held.connections.remove(index);
            self.eis_release_devices(&mut connected);
        }
        PostAction::Remove
    }

    fn eis_connected(
        &mut self,
        session: SessionId,
        id: ConnectionId,
        connection: &Connection,
    ) -> bool {
        if connection.context_type() != eis::handshake::ContextType::Sender {
            connection.disconnected(
                eis::connection::DisconnectReason::Mode,
                Some("only senders are let in"),
            );
            return false;
        }
        let Some(held) = self.eis.sessions.get_mut(&session) else {
            return false;
        };
        let mut offered = BitFlags::empty();
        if held.capabilities.contains(Capability::Pointer) {
            offered |= DeviceCapability::Pointer
                | DeviceCapability::PointerAbsolute
                | DeviceCapability::Button
                | DeviceCapability::Scroll;
        }
        if held.capabilities.contains(Capability::Keyboard) {
            offered |= DeviceCapability::Keyboard | DeviceCapability::Text;
        }
        if held.capabilities.contains(Capability::Touchscreen) {
            offered |= DeviceCapability::Touch;
        }
        let Some(connected) = held.connections.iter_mut().find(|held| held.id == id) else {
            return false;
        };
        connected.seat = Some(connection.add_seat(Some("default"), offered));
        connected.connection = Some(connection.clone());
        true
    }

    fn eis_request(&mut self, session: SessionId, id: ConnectionId, request: EisRequest) {
        if let EisRequest::Bind(bind) = request {
            if let Some(connected) = self.eis_connected_mut(session, id) {
                connected.bound = bind.capabilities;
            }
            self.eis_bind(session, id);
            return;
        }
        let Some(device) = request.device().cloned() else {
            return;
        };
        let Some(connected) = self.eis_connected_mut(session, id) else {
            return;
        };
        let Some(index) = connected
            .devices
            .iter()
            .position(|held| held.device == device)
        else {
            return;
        };
        // Out of its connection while its input is handled, which may
        // reach back into the sessions.
        let mut held = connected.devices.remove(index);
        match request {
            EisRequest::DeviceClosed(_) => {
                self.eis_release(&mut held);
                held.device.remove();
                return;
            }
            EisRequest::DeviceStopEmulating(_) => self.eis_release(&mut held),
            request => self.eis_input(session, &mut held, request),
        }
        if let Some(connected) = self.eis_connected_mut(session, id) {
            connected
                .devices
                .insert(index.min(connected.devices.len()), held);
        }
    }

    fn eis_connected_mut(
        &mut self,
        session: SessionId,
        id: ConnectionId,
    ) -> Option<&mut Connected> {
        self.eis
            .sessions
            .get_mut(&session)?
            .connections
            .iter_mut()
            .find(|held| held.id == id)
    }

    fn eis_input(&mut self, session: SessionId, device: &mut Device, request: EisRequest) {
        let time = InputTime::now();
        // A client can send anything, and the pointer stays wherever one such
        // number puts it.
        let numbers = match &request {
            EisRequest::PointerMotion(motion) => [motion.dx, motion.dy],
            EisRequest::PointerMotionAbsolute(motion) => [motion.dx_absolute, motion.dy_absolute],
            EisRequest::ScrollDelta(scroll) => [scroll.dx, scroll.dy],
            EisRequest::TouchDown(down) => [down.x, down.y],
            EisRequest::TouchMotion(motion) => [motion.x, motion.y],
            _ => [0.0; 2],
        };
        if !numbers.iter().all(|number| number.is_finite()) {
            return;
        }
        if matches!(
            request,
            EisRequest::PointerMotion(_)
                | EisRequest::PointerMotionAbsolute(_)
                | EisRequest::Button(_)
                | EisRequest::ScrollDelta(_)
                | EisRequest::ScrollDiscrete(_)
        ) {
            self.pointer_device_used();
        }
        match request {
            EisRequest::PointerMotion(motion) => {
                let delta = Point::from((f64::from(motion.dx), f64::from(motion.dy)));
                self.pointer_moved_by(delta, delta, time);
            }
            EisRequest::PointerMotionAbsolute(motion) => {
                let at = (f64::from(motion.dx_absolute), f64::from(motion.dy_absolute));
                if let Some(at) = self.eis_to_layout(session, device, at.into()) {
                    self.pointer_moved(at, time);
                }
            }
            EisRequest::Button(button) => {
                let pressed = button.state == eis::button::ButtonState::Press;
                if track_press(
                    &mut device.buttons,
                    button.button,
                    pressed,
                    MAX_HELD_BUTTONS,
                ) {
                    let state = if pressed {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    };
                    self.pointer_button(button.button, state, time);
                }
            }
            EisRequest::ScrollDelta(scroll) => {
                let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
                for (axis, delta) in [(Axis::Horizontal, scroll.dx), (Axis::Vertical, scroll.dy)] {
                    if delta != 0.0 {
                        frame = frame.value(axis, f64::from(delta));
                    }
                }
                self.pointer_scrolled(frame);
            }
            EisRequest::ScrollStop(reis::request::ScrollStop { x, y, .. })
            | EisRequest::ScrollCancel(reis::request::ScrollCancel { x, y, .. }) => {
                let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
                for (axis, stopped) in [(Axis::Horizontal, x), (Axis::Vertical, y)] {
                    if stopped {
                        frame = frame.stop(axis);
                    }
                }
                self.pointer_scrolled(frame);
            }
            EisRequest::ScrollDiscrete(scroll) => {
                let mut frame = AxisFrame::new(time).source(AxisSource::Wheel);
                for (axis, steps) in [
                    (Axis::Horizontal, scroll.discrete_dx),
                    (Axis::Vertical, scroll.discrete_dy),
                ] {
                    if steps != 0 {
                        frame = frame
                            .value(axis, f64::from(steps) / 120.0 * DETENT)
                            .v120(axis, steps);
                    }
                }
                self.pointer_scrolled(frame);
            }
            EisRequest::KeyboardKey(_) | EisRequest::TextKeysym(_) | EisRequest::TextUtf8(_) => {
                self.eis_keys(device, request, time);
            }
            EisRequest::TouchDown(_)
            | EisRequest::TouchMotion(_)
            | EisRequest::TouchUp(_)
            | EisRequest::TouchCancel(_)
            | EisRequest::Frame(_) => self.eis_touch(session, device, request, time),
            _ => {}
        }
    }

    fn eis_keys(&mut self, device: &mut Device, request: EisRequest, time: InputTime) {
        match request {
            EisRequest::KeyboardKey(key) => {
                let Some(keycode) = evdev_keycode(key.key) else {
                    return;
                };
                let pressed = key.state == eis::keyboard::KeyState::Press;
                if track_press(&mut device.keys, key.key, pressed, MAX_HELD_KEYS) {
                    let state = if pressed {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    };
                    self.key(keycode, state, time, KeyOrigin::Remote);
                }
            }
            EisRequest::TextKeysym(text) => {
                let pressed = text.state == eis::keyboard::KeyState::Press;
                let changed =
                    track_press(&mut device.keysyms, text.keysym, pressed, MAX_HELD_KEYSYMS);
                let action = if pressed {
                    KeyAction::Press
                } else {
                    KeyAction::Release
                };
                if changed
                    && !self.inject_keysym(Keysym::new(text.keysym), action, KeyOrigin::Remote)
                {
                    device.keysyms.remove(&text.keysym);
                }
            }
            EisRequest::TextUtf8(text) => {
                if let Err(error) = self.inject_text(&text.text, KeyOrigin::Remote) {
                    tracing::debug!("remote text was not typed: {error}");
                }
            }
            _ => {}
        }
    }

    fn eis_touch(
        &mut self,
        session: SessionId,
        device: &mut Device,
        request: EisRequest,
        time: InputTime,
    ) {
        match request {
            EisRequest::TouchDown(down) => {
                if device.fingers.contains_key(&down.touch_id)
                    || device.fingers.len() >= MAX_HELD_FINGERS
                {
                    return;
                }
                let at = (f64::from(down.x), f64::from(down.y)).into();
                if let Some(at) = self.eis_to_layout(session, device, at) {
                    let finger = self.eis.next_finger;
                    self.eis.next_finger = finger.wrapping_add(1);
                    device.fingers.insert(down.touch_id, finger);
                    device.touched = true;
                    self.touch_down(finger, at, time);
                }
            }
            EisRequest::TouchMotion(motion) => {
                let at = (f64::from(motion.x), f64::from(motion.y)).into();
                if let Some(&finger) = device.fingers.get(&motion.touch_id)
                    && let Some(at) = self.eis_to_layout(session, device, at)
                {
                    device.touched = true;
                    self.touch_moved(finger, at, time);
                }
            }
            EisRequest::TouchUp(up) => {
                if let Some(finger) = device.fingers.remove(&up.touch_id) {
                    device.touched = true;
                    self.touch_up(finger, time);
                }
            }
            // A cancel ends the seat's frame itself.
            EisRequest::TouchCancel(cancel) => {
                if let Some(finger) = device.fingers.remove(&cancel.touch_id) {
                    device.touched = false;
                    self.touch_cancelled(finger);
                }
            }
            EisRequest::Frame(_) if std::mem::take(&mut device.touched) => self.touch_frame(),
            _ => {}
        }
    }

    fn eis_release(&mut self, device: &mut Device) {
        let time = InputTime::now();
        for key in std::mem::take(&mut device.keys) {
            if let Some(keycode) = evdev_keycode(key) {
                self.key(keycode, KeyState::Released, time, KeyOrigin::Remote);
            }
        }
        for keysym in std::mem::take(&mut device.keysyms) {
            self.inject_keysym(Keysym::new(keysym), KeyAction::Release, KeyOrigin::Remote);
        }
        for button in std::mem::take(&mut device.buttons) {
            self.pointer_button(button, ButtonState::Released, time);
        }
        // Lifted fingers would tap; these never finished what they began.
        device.touched = false;
        for finger in std::mem::take(&mut device.fingers).into_values() {
            self.touch_cancelled(finger);
        }
    }

    fn eis_release_devices(&mut self, connected: &mut Connected) {
        for mut device in std::mem::take(&mut connected.devices) {
            self.eis_release(&mut device);
        }
    }

    fn eis_drop(&mut self, mut connected: Connected) {
        self.eis_release_devices(&mut connected);
        if let Some(connection) = &connected.connection {
            connection.disconnected(eis::connection::DisconnectReason::Disconnected, None);
            let _ = connection.flush();
        }
        self.loop_handle.remove(connected.token);
    }

    fn eis_bind(&mut self, session: SessionId, id: ConnectionId) {
        let Some(connected) = self.eis_connected_mut(session, id) else {
            return;
        };
        let mut old = std::mem::take(&mut connected.devices);
        let bound = connected.bound;
        for device in &mut old {
            self.eis_release(device);
            device.device.remove();
        }
        let Some(held) = self.eis.sessions.get(&session) else {
            return;
        };
        let windows: Vec<(String, String)> = held
            .targets
            .iter()
            .filter_map(|target| match &target.shared {
                Shared::Toplevel(identifier) => {
                    Some((identifier.clone(), target.mapping_id.clone()))
                }
                Shared::Output(_) => None,
            })
            .collect();
        let windows_only = !held.targets.is_empty() && windows.len() == held.targets.len();
        let mut kinds = Vec::new();
        if bound.contains(DeviceCapability::Pointer) {
            kinds.push((Kind::Relative, None));
        }
        // Positions on the screen, by pointer or by finger.
        if bound.intersects(DeviceCapability::PointerAbsolute | DeviceCapability::Touch) {
            if !windows_only {
                kinds.push((Kind::Outputs, None));
            }
            kinds.extend(
                windows
                    .into_iter()
                    .map(|window| (Kind::Window, Some(window))),
            );
        }
        if bound.contains(DeviceCapability::Keyboard) {
            kinds.push((Kind::Keyboard, None));
        }
        if bound.contains(DeviceCapability::Text) {
            kinds.push((Kind::Text, None));
        }
        let devices: Vec<Device> = kinds
            .into_iter()
            .filter_map(|(kind, window)| self.eis_device(session, id, kind, window))
            .collect();
        if let Some(connected) = self.eis_connected_mut(session, id) {
            connected.devices = devices;
            if let Some(connection) = &connected.connection {
                let _ = connection.flush();
            }
        }
    }

    fn eis_device(
        &self,
        session: SessionId,
        id: ConnectionId,
        kind: Kind,
        window: Option<(String, String)>,
    ) -> Option<Device> {
        let held = self.eis.sessions.get(&session)?;
        let connected = held.connections.iter().find(|held| held.id == id)?;
        let seat = connected.seat.as_ref()?;
        let bound = connected.bound;
        let pointer_extras = bound & (DeviceCapability::Button | DeviceCapability::Scroll);
        let absolute = if bound.contains(DeviceCapability::PointerAbsolute) {
            pointer_extras | DeviceCapability::PointerAbsolute
        } else {
            BitFlags::empty()
        } | (bound & DeviceCapability::Touch);
        let mut origin = Point::default();
        let mut size = (0, 0);
        let (name, capabilities, regions) = match kind {
            Kind::Relative => (
                "meridian pointer",
                pointer_extras | DeviceCapability::Pointer,
                Vec::new(),
            ),
            Kind::Outputs => {
                let (left_top, regions) = self.eis_output_regions(held)?;
                origin = left_top;
                ("meridian monitors", absolute, regions)
            }
            Kind::Window => {
                let (identifier, mapping) = window.as_ref()?;
                let window = self
                    .shell
                    .window(self.toplevels.window_by_identifier(identifier)?)?;
                let geometry = window.geometry().size;
                size = (geometry.w, geometry.h);
                let area = Rectangle::from_size((geometry.w.max(1), geometry.h.max(1)).into());
                (
                    "meridian window",
                    absolute,
                    vec![Region {
                        area,
                        scale: 1.0,
                        mapping: mapping.clone(),
                    }],
                )
            }
            Kind::Keyboard => (
                "meridian keyboard",
                DeviceCapability::Keyboard.into(),
                Vec::new(),
            ),
            Kind::Text => ("meridian text", DeviceCapability::Text.into(), Vec::new()),
        };
        let keymap = (kind == Kind::Keyboard).then(|| keymap(self)).flatten();
        let device = seat.add_device(Some(name), DeviceType::Virtual, capabilities, |device| {
            for Region {
                area,
                scale,
                mapping,
            } in &regions
            {
                // A mapping ID goes with the region that follows it.
                if !mapping.is_empty() {
                    device.device().region_mapping_id(mapping);
                }
                device.device().region(
                    area.loc.x.unsigned_abs(),
                    area.loc.y.unsigned_abs(),
                    area.size.w.unsigned_abs(),
                    area.size.h.unsigned_abs(),
                    *scale as f32,
                );
            }
            if let (Some(keyboard), Some(keymap)) = (device.interface::<eis::Keyboard>(), &keymap) {
                keyboard.keymap(KeymapType::Xkb, keymap.size(), keymap.fd());
            }
        });
        device.resumed();
        Some(Device {
            device,
            kind,
            window: window.map(|(identifier, _)| identifier),
            size,
            origin,
            keys: HashSet::new(),
            keysyms: HashSet::new(),
            buttons: HashSet::new(),
            fingers: HashMap::new(),
            touched: false,
        })
    }

    fn eis_output_regions(&self, session: &Session) -> Option<(Point<i32, Logical>, Vec<Region>)> {
        let outputs: Vec<Region> = self
            .shell
            .outputs
            .iter()
            .filter_map(|output| {
                let shared = session
                    .targets
                    .iter()
                    .find(|target| target.shared == Shared::Output(output.name()));
                (session.targets.is_empty() || shared.is_some()).then(|| Region {
                    area: output_area(output),
                    scale: output.current_scale(),
                    mapping: shared
                        .map(|target| target.mapping_id.clone())
                        .unwrap_or_default(),
                })
            })
            .filter(|region| !region.area.is_empty())
            .collect();
        let left = outputs.iter().map(|region| region.area.loc.x).min()?;
        let top = outputs.iter().map(|region| region.area.loc.y).min()?;
        let origin = Point::from((left, top));
        let regions = outputs
            .into_iter()
            .map(|region| Region {
                area: Rectangle::new(region.area.loc - origin, region.area.size),
                ..region
            })
            .collect();
        Some((origin, regions))
    }

    fn eis_to_layout(
        &self,
        session: SessionId,
        device: &Device,
        at: Point<f64, Logical>,
    ) -> Option<Point<f64, Logical>> {
        match device.kind {
            Kind::Outputs => {
                let at = at + device.origin.to_f64();
                let held = self.eis.sessions.get(&session)?;
                self.shell
                    .outputs
                    .iter()
                    .filter(|output| {
                        held.targets.is_empty()
                            || held
                                .targets
                                .iter()
                                .any(|target| target.shared == Shared::Output(output.name()))
                    })
                    .any(|output| output_area(output).to_f64().contains(at))
                    .then_some(at)
            }
            Kind::Window => {
                let window = self.shell.window(
                    self.toplevels
                        .window_by_identifier(device.window.as_deref()?)?,
                )?;
                let size = window.geometry().size;
                // A capture of the window shows its surface, under the
                // titlebar.
                let inside = Point::from((
                    at.x.clamp(0.0, f64::from((size.w - 1).max(0))),
                    at.y.clamp(0.0, f64::from((size.h - 1).max(0))),
                ));
                Some(window.content_origin().to_f64() + inside)
            }
            _ => None,
        }
    }

    pub(crate) fn eis_outputs_changed(&mut self) {
        let stale: Vec<(SessionId, ConnectionId)> = self
            .eis
            .sessions
            .iter()
            .flat_map(|(&session, held)| {
                held.connections
                    .iter()
                    .filter(|connected| {
                        connected
                            .devices
                            .iter()
                            .any(|device| device.kind == Kind::Outputs)
                    })
                    .map(move |connected| (session, connected.id))
            })
            .collect();
        for (session, id) in stale {
            self.eis_bind(session, id);
        }
    }

    pub(crate) fn eis_windows_changed(&mut self) {
        let mut stale = Vec::new();
        for (&session, held) in &self.eis.sessions {
            for connected in &held.connections {
                let resized = connected.devices.iter().any(|device| {
                    device.kind == Kind::Window
                        && device.holds_nothing()
                        && device
                            .window
                            .as_deref()
                            .and_then(|identifier| self.toplevels.window_by_identifier(identifier))
                            .and_then(|window| self.shell.window(window))
                            .is_some_and(|window| {
                                let size = window.geometry().size;
                                (size.w, size.h) != device.size
                            })
                });
                if resized {
                    stale.push((session, connected.id));
                }
            }
        }
        for (session, id) in stale {
            self.eis_bind(session, id);
        }
    }
}
