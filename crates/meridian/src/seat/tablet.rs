//! tablet-v2: drawing tablets and the tools used on them, told to the
//! clients that take them. A tool keeps the surface it touched while its
//! tip or one of its buttons is down, as a pointer keeps the surface it
//! pressed on, so a stroke carried past a canvas's edge stays its own.

use std::path::PathBuf;

use bitflags::bitflags;
use wayland_protocols::wp::tablet::zv2::server::{
    zwp_tablet_manager_v2::{self, ZwpTabletManagerV2},
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
    zwp_tablet_v2::{self, ZwpTabletV2},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource,
    backend::{ClientId, ObjectId},
    protocol::wl_surface::WlSurface,
};

use super::{cursor, serials};
use crate::{
    compositor::{Role, get_role, give_role, with_states},
    cursor::CursorImage,
    dispatch::{Binds, Requests},
    geometry::{Logical, Point},
    render::SurfaceHit,
    seat::events::{ButtonState, InputTime},
    serial::Serial,
    state::State,
};

const VERSION: u32 = 1;
const NORMALIZED: f64 = 65535.0;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpTabletManagerV2, _>(VERSION, ManagerGlobal);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbId {
    pub vendor: u32,
    pub product: u32,
}

/// A tablet, as clients are told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tablet {
    pub name: String,
    pub usb_id: Option<UsbId>,
    pub syspath: Option<PathBuf>,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Capabilities: u8 {
        const PRESSURE = 1;
        const DISTANCE = 1 << 1;
        const TILT = 1 << 2;
        const ROTATION = 1 << 3;
        const SLIDER = 1 << 4;
        const WHEEL = 1 << 5;
    }
}

/// A tool, as clients are told of it: one that reports no serial is the
/// same tool on whichever tablet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    pub kind: zwp_tablet_tool_v2::Type,
    pub serial: u64,
    pub wacom_id: u64,
    pub capabilities: Capabilities,
}

/// What of a tool's axes changed, each as libinput reports it: pressure,
/// distance and the slider from 0 to 1 (the slider from -1), tilt and
/// rotation in degrees, the wheel in degrees and clicks.
#[derive(Debug, Clone, Copy, Default)]
pub struct Axes {
    pub pressure: Option<f64>,
    pub distance: Option<f64>,
    pub tilt: Option<(f64, f64)>,
    pub rotation: Option<f64>,
    pub slider: Option<f64>,
    pub wheel: Option<(f64, i32)>,
}

/// The tablets and tools there are, and every client's objects of them.
#[derive(Debug, Default)]
pub struct Tablets {
    seats: Vec<ZwpTabletSeatV2>,
    tablets: Vec<Present<Tablet, ZwpTabletV2>>,
    tools: Vec<ToolState>,
}

#[derive(Debug)]
struct Present<T, O> {
    what: T,
    objects: Vec<O>,
}

#[derive(Debug)]
struct ToolState {
    tool: Tool,
    objects: Vec<ZwpTabletToolV2>,
    tablet: Option<Tablet>,
    focus: Option<(SurfaceHit, Serial)>,
    down: Option<Serial>,
    buttons: Vec<u32>,
    pressed: Option<(Serial, WlSurface)>,
}

impl ToolState {
    fn objects_of<'a>(
        &'a self,
        surface: &'a WlSurface,
    ) -> impl Iterator<Item = &'a ZwpTabletToolV2> {
        self.objects
            .iter()
            .filter(|object| object.id().same_client_as(&surface.id()))
    }

    fn held(&self) -> bool {
        self.down.is_some() || !self.buttons.is_empty()
    }
}

#[derive(Debug)]
struct Object<T> {
    seat: ObjectId,
    what: T,
}

impl Tablets {
    fn tool(&self, tool: &Tool) -> Option<&ToolState> {
        self.tools.iter().find(|state| state.tool == *tool)
    }

    fn tool_mut(&mut self, tool: &Tool) -> Option<&mut ToolState> {
        self.tools.iter_mut().find(|state| state.tool == *tool)
    }

    pub fn knows(&self, tool: &Tool) -> bool {
        self.tool(tool).is_some()
    }

    pub fn has(&self, tablet: &Tablet) -> bool {
        self.tablets.iter().any(|present| present.what == *tablet)
    }

    fn tablet_object(&self, tablet: &Tablet, tool: &ZwpTabletToolV2) -> Option<&ZwpTabletV2> {
        let seat = &tool.data::<Object<Tool>>()?.seat;
        self.tablets
            .iter()
            .find(|present| present.what == *tablet)?
            .objects
            .iter()
            .find(|object| {
                object
                    .data::<Object<Tablet>>()
                    .is_some_and(|data| data.seat == *seat)
            })
    }
}

fn announce_tablet(
    display: &DisplayHandle,
    seat: &ZwpTabletSeatV2,
    tablet: &Tablet,
) -> Option<ZwpTabletV2> {
    let client = seat.client()?;
    let object = client
        .create_resource::<ZwpTabletV2, _, State>(
            display,
            seat.version(),
            Object {
                seat: seat.id(),
                what: tablet.clone(),
            },
        )
        .ok()?;
    seat.tablet_added(&object);
    object.name(tablet.name.clone());
    if let Some(usb_id) = tablet.usb_id {
        object.id(usb_id.vendor, usb_id.product);
    }
    if let Some(path) = tablet.syspath.as_ref().and_then(|path| path.to_str()) {
        object.path(path.to_owned());
    }
    object.done();
    Some(object)
}

fn announce_tool(
    display: &DisplayHandle,
    seat: &ZwpTabletSeatV2,
    tool: &Tool,
) -> Option<ZwpTabletToolV2> {
    let client = seat.client()?;
    let object = client
        .create_resource::<ZwpTabletToolV2, _, State>(
            display,
            seat.version(),
            Object {
                seat: seat.id(),
                what: *tool,
            },
        )
        .ok()?;
    seat.tool_added(&object);
    object._type(tool.kind);
    let halves = |value: u64| ((value >> 32) as u32, value as u32);
    let (high, low) = halves(tool.serial);
    object.hardware_serial(high, low);
    let (high, low) = halves(tool.wacom_id);
    object.hardware_id_wacom(high, low);
    for (flag, capability) in [
        (
            Capabilities::PRESSURE,
            zwp_tablet_tool_v2::Capability::Pressure,
        ),
        (
            Capabilities::DISTANCE,
            zwp_tablet_tool_v2::Capability::Distance,
        ),
        (Capabilities::TILT, zwp_tablet_tool_v2::Capability::Tilt),
        (
            Capabilities::ROTATION,
            zwp_tablet_tool_v2::Capability::Rotation,
        ),
        (Capabilities::SLIDER, zwp_tablet_tool_v2::Capability::Slider),
        (Capabilities::WHEEL, zwp_tablet_tool_v2::Capability::Wheel),
    ] {
        if tool.capabilities.contains(flag) {
            object.capability(capability);
        }
    }
    object.done();
    Some(object)
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ZwpTabletManagerV2> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpTabletManagerV2>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<ZwpTabletManagerV2> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpTabletManagerV2,
        request: zwp_tablet_manager_v2::Request,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwp_tablet_manager_v2::Request::GetTabletSeat { tablet_seat, .. } = request else {
            return;
        };
        let seat = data_init.init(tablet_seat, TabletSeat);
        state.tablet_seat_bound(display, &seat);
    }
}

#[derive(Debug)]
struct TabletSeat;

impl Requests<ZwpTabletSeatV2> for TabletSeat {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpTabletSeatV2,
        _request: zwp_tablet_seat_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpTabletSeatV2) {
        state.tablets.seats.retain(|seat| seat != resource);
    }
}

impl Requests<ZwpTabletV2> for Object<Tablet> {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpTabletV2,
        _request: zwp_tablet_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpTabletV2) {
        for present in &mut state.tablets.tablets {
            present.objects.retain(|object| object != resource);
        }
    }
}

impl Requests<ZwpTabletToolV2> for Object<Tool> {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpTabletToolV2,
        request: zwp_tablet_tool_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let zwp_tablet_tool_v2::Request::SetCursor {
            serial,
            surface,
            hotspot_x,
            hotspot_y,
        } = request
        else {
            return;
        };
        state.set_tool_cursor(
            resource,
            &self.what,
            Serial::from(serial),
            surface,
            (hotspot_x, hotspot_y),
        );
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpTabletToolV2) {
        for tool in &mut state.tablets.tools {
            tool.objects.retain(|object| object != resource);
        }
    }
}

struct CursorOf(Tool);

impl State {
    fn tablet_seat_bound(&mut self, display: &DisplayHandle, seat: &ZwpTabletSeatV2) {
        let tablets = &mut self.tablets;
        tablets.seats.push(seat.clone());
        for present in &mut tablets.tablets {
            present
                .objects
                .extend(announce_tablet(display, seat, &present.what));
        }
        let mut entered = Vec::new();
        for tool in &mut tablets.tools {
            let Some(object) = announce_tool(display, seat, &tool.tool) else {
                continue;
            };
            tool.objects.push(object.clone());
            if let Some(((surface, _), _)) = &tool.focus
                && object.id().same_client_as(&surface.id())
            {
                entered.push((tool.tool, object));
            }
        }
        for (tool, object) in entered {
            let Some(state) = self.tablets.tool(&tool) else {
                continue;
            };
            let (Some(tablet), Some(((surface, _), serial))) = (&state.tablet, &state.focus) else {
                continue;
            };
            let Some(tablet) = self.tablets.tablet_object(tablet, &object) else {
                continue;
            };
            object.proximity_in((*serial).into(), tablet, surface);
            if let Some(down) = state.down {
                object.down(down.into());
            }
            for &button in &state.buttons {
                object.button(
                    (*serial).into(),
                    button,
                    zwp_tablet_tool_v2::ButtonState::Pressed,
                );
            }
            object.frame(InputTime::now().millis());
        }
    }

    pub(crate) fn add_tablet(&mut self, tablet: &Tablet) {
        if self.tablets.has(tablet) {
            return;
        }
        let display = self.display.clone();
        let objects = self
            .tablets
            .seats
            .iter()
            .filter_map(|seat| announce_tablet(&display, seat, tablet))
            .collect();
        self.tablets.tablets.push(Present {
            what: tablet.clone(),
            objects,
        });
    }

    pub(crate) fn remove_tablet(&mut self, tablet: &Tablet, time: InputTime) {
        let near: Vec<Tool> = self
            .tablets
            .tools
            .iter()
            .filter(|tool| tool.tablet.as_ref() == Some(tablet))
            .map(|tool| tool.tool)
            .collect();
        for tool in &near {
            self.tool_away(tool, time);
        }
        let tablets = &mut self.tablets;
        if let Some(at) = tablets
            .tablets
            .iter()
            .position(|present| present.what == *tablet)
        {
            for object in tablets.tablets.remove(at).objects {
                object.removed();
            }
        }
        if tablets.tablets.is_empty() {
            for tool in tablets.tools.drain(..) {
                for object in tool.objects {
                    object.removed();
                }
            }
        }
    }

    pub(crate) fn takes_tool(&self, tool: &Tool, surface: &WlSurface) -> bool {
        self.tablets
            .tool(tool)
            .is_some_and(|state| state.objects_of(surface).next().is_some())
    }

    pub(crate) fn tool_near(&mut self, tool: &Tool, tablet: &Tablet) {
        if !self.tablets.has(tablet) {
            return;
        }
        if !self.tablets.knows(tool) {
            let display = self.display.clone();
            let tablets = &mut self.tablets;
            let objects = tablets
                .seats
                .iter()
                .filter_map(|seat| announce_tool(&display, seat, tool))
                .collect();
            tablets.tools.push(ToolState {
                tool: *tool,
                objects,
                tablet: None,
                focus: None,
                down: None,
                buttons: Vec::new(),
                pressed: None,
            });
        }
        if let Some(state) = self.tablets.tool_mut(tool) {
            state.tablet = Some(tablet.clone());
        }
    }

    pub(crate) fn tool_moved(
        &mut self,
        tool: &Tool,
        focus: Option<SurfaceHit>,
        at: Point<f64, Logical>,
        axes: &Axes,
        time: InputTime,
    ) {
        let Some(state) = self.tablets.tool(tool) else {
            return;
        };
        let current = state.focus.as_ref().map(|(hit, _)| hit.clone());
        let holds = state.held()
            && current
                .as_ref()
                .is_some_and(|(surface, _)| surface.is_alive());
        let focus = if holds { current.clone() } else { focus };
        let same = current.as_ref().map(|(surface, _)| surface)
            == focus.as_ref().map(|(surface, _)| surface);
        if !same {
            self.tool_leave(tool, time);
            if let Some(hit) = focus {
                self.tool_enter(tool, hit);
            }
        }
        let Some(state) = self.tablets.tool(tool) else {
            return;
        };
        let Some(((surface, origin), _)) = &state.focus else {
            return;
        };
        let scale = crate::compositor::client_scale_of(surface);
        let local = (at - *origin).upscale(scale);
        for object in state.objects_of(surface) {
            object.motion(local.x, local.y);
            send_axes(object, axes);
            object.frame(time.millis());
        }
    }

    pub(crate) fn tool_tip(&mut self, tool: &Tool, down: bool, time: InputTime) {
        let Some(state) = self.tablets.tool_mut(tool) else {
            return;
        };
        if down == state.down.is_some() {
            return;
        }
        let serial = Serial::next();
        state.down = down.then_some(serial);
        let Some(((surface, _), _)) = &state.focus else {
            return;
        };
        if down {
            serials::note(surface, serial);
            state.pressed = Some((serial, surface.clone()));
        }
        for object in state.objects_of(surface) {
            if down {
                object.down(serial.into());
            } else {
                object.up();
            }
            object.frame(time.millis());
        }
    }

    pub(crate) fn tool_button(
        &mut self,
        tool: &Tool,
        button: u32,
        pressed: ButtonState,
        time: InputTime,
    ) {
        let Some(state) = self.tablets.tool_mut(tool) else {
            return;
        };
        let pressed = pressed == ButtonState::Pressed;
        if pressed == state.buttons.contains(&button) {
            return;
        }
        if pressed {
            state.buttons.push(button);
        } else {
            state.buttons.retain(|&held| held != button);
        }
        let Some(((surface, _), _)) = &state.focus else {
            return;
        };
        let serial = Serial::next();
        serials::note(surface, serial);
        if pressed {
            state.pressed = Some((serial, surface.clone()));
        }
        let button_state = if pressed {
            zwp_tablet_tool_v2::ButtonState::Pressed
        } else {
            zwp_tablet_tool_v2::ButtonState::Released
        };
        for object in state.objects_of(surface) {
            object.button(serial.into(), button, button_state);
            object.frame(time.millis());
        }
    }

    pub(crate) fn tool_away(&mut self, tool: &Tool, time: InputTime) {
        let Some(state) = self.tablets.tool_mut(tool) else {
            return;
        };
        let released = std::mem::take(&mut state.buttons);
        if let Some(((surface, _), _)) = &state.focus {
            let serial = Serial::next();
            for object in state.objects_of(surface) {
                for &button in &released {
                    object.button(
                        serial.into(),
                        button,
                        zwp_tablet_tool_v2::ButtonState::Released,
                    );
                }
            }
        }
        self.tool_leave(tool, time);
        if let Some(state) = self.tablets.tool_mut(tool) {
            state.tablet = None;
        }
    }

    fn tool_enter(&mut self, tool: &Tool, hit: SurfaceHit) {
        let serial = Serial::next();
        let tablets = &self.tablets;
        let Some(state) = tablets.tool(tool) else {
            return;
        };
        let Some(tablet) = &state.tablet else {
            return;
        };
        for object in state.objects_of(&hit.0) {
            if let Some(tablet) = tablets.tablet_object(tablet, object) {
                object.proximity_in(serial.into(), tablet, &hit.0);
            }
        }
        serials::note(&hit.0, serial);
        if let Some(state) = self.tablets.tool_mut(tool) {
            state.focus = Some((hit, serial));
        }
    }

    fn tool_leave(&mut self, tool: &Tool, time: InputTime) {
        let Some(state) = self.tablets.tool_mut(tool) else {
            return;
        };
        let down = state.down.take();
        let Some(((surface, _), _)) = state.focus.take() else {
            return;
        };
        for object in state.objects_of(&surface) {
            if down.is_some() {
                object.up();
            }
            object.proximity_out();
            object.frame(time.millis());
        }
    }

    pub(crate) fn tool_presses(&self) -> impl Iterator<Item = &(Serial, WlSurface)> {
        self.tablets
            .tools
            .iter()
            .filter_map(|state| state.pressed.as_ref())
    }

    pub(crate) fn tool_pressed_with(&self, object: &impl Resource, serial: Serial) -> bool {
        self.tablets.tools.iter().any(|state| {
            state.pressed.as_ref().is_some_and(|(pressed, surface)| {
                *pressed == serial && surface.id().same_client_as(&object.id())
            })
        })
    }

    pub(crate) fn tool_cursor_allowed(&self, object: &ZwpTabletToolV2, serial: Serial) -> bool {
        let Some(tool) = object.data::<Object<Tool>>() else {
            return false;
        };
        self.tablets.tool(&tool.what).is_some_and(|state| {
            state.focus.as_ref().is_some_and(|((focused, _), entered)| {
                *entered == serial && focused.id().same_client_as(&object.id())
            })
        })
    }

    fn set_tool_cursor(
        &mut self,
        object: &ZwpTabletToolV2,
        tool: &Tool,
        serial: Serial,
        surface: Option<WlSurface>,
        hotspot: (i32, i32),
    ) {
        if !self.tool_cursor_allowed(object, serial) {
            return;
        }
        let Some(surface) = surface else {
            self.shell.cursor.set(CursorImage::Hidden);
            return;
        };
        let taken = give_role(&surface, Role::ToolCursor).is_ok();
        if !taken && get_role(&surface) != Some(Role::ToolCursor) {
            object.post_error(
                zwp_tablet_tool_v2::Error::Role,
                "the surface has another role",
            );
            return;
        }
        let scale = crate::compositor::client_scale_of(&surface);
        let hotspot = Point::<f64, Logical>::from((f64::from(hotspot.0), f64::from(hotspot.1)))
            .downscale(scale)
            .to_i32_round();
        let others = with_states(&surface, |states| {
            let data = &states.data_map;
            data.insert_if_missing(|| CursorOf(*tool));
            if data.get::<CursorOf>().is_some_and(|of| of.0 != *tool) {
                return true;
            }
            false
        });
        if others {
            object.post_error(
                zwp_tablet_tool_v2::Error::Role,
                "the surface is the cursor of another tool",
            );
            return;
        }
        cursor::set_hotspot(&surface, hotspot);
        self.shell.cursor.set(CursorImage::Surface(surface));
    }
}

fn send_axes(object: &ZwpTabletToolV2, axes: &Axes) {
    let normalized = |value: f64| (value.clamp(0.0, 1.0) * NORMALIZED) as u32;
    if let Some(pressure) = axes.pressure {
        object.pressure(normalized(pressure));
    }
    if let Some(distance) = axes.distance {
        object.distance(normalized(distance));
    }
    if let Some((x, y)) = axes.tilt {
        object.tilt(x, y);
    }
    if let Some(degrees) = axes.rotation {
        object.rotation(degrees);
    }
    if let Some(position) = axes.slider {
        object.slider((position.clamp(-1.0, 1.0) * NORMALIZED) as i32);
    }
    if let Some((degrees, clicks)) = axes.wheel {
        object.wheel(degrees, clicks);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::net::UnixStream,
        sync::mpsc,
        time::{Duration, Instant},
    };

    use calloop::EventLoop;
    use wayland_client::{
        Connection, Dispatch, QueueHandle, event_created_child,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_registry, wl_seat::WlSeat},
    };
    use wayland_protocols::wp::tablet::zv2::client::{
        zwp_tablet_manager_v2::{self, ZwpTabletManagerV2},
        zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
        zwp_tablet_v2::{self, ZwpTabletV2},
    };

    use super::*;
    use crate::{
        config::{BackendKind, Config, SettingsSource},
        geometry::Size,
    };

    const VENDOR: u32 = 0x1234;
    const PRODUCT: u32 = 0x5678;

    #[derive(Default)]
    struct TabletClient {
        id: Option<(u32, u32)>,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for TabletClient {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSeat, ()> for TabletClient {
        fn event(
            _: &mut Self,
            _: &WlSeat,
            _: wayland_client::protocol::wl_seat::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwpTabletManagerV2, ()> for TabletClient {
        fn event(
            _: &mut Self,
            _: &ZwpTabletManagerV2,
            _: zwp_tablet_manager_v2::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwpTabletSeatV2, ()> for TabletClient {
        fn event(
            _: &mut Self,
            _: &ZwpTabletSeatV2,
            _: zwp_tablet_seat_v2::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }

        event_created_child!(TabletClient, ZwpTabletSeatV2, [
            zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        ]);
    }

    impl Dispatch<ZwpTabletV2, ()> for TabletClient {
        fn event(
            client: &mut Self,
            _: &ZwpTabletV2,
            event: zwp_tablet_v2::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let zwp_tablet_v2::Event::Id { vid, pid } = event {
                client.id = Some((vid, pid));
            }
        }
    }

    #[test]
    fn tablet_id_event_sends_vendor_before_product() {
        let mut event_loop = EventLoop::try_new().expect("event loop");
        let config = Config {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: Some(Size::from((64, 48))),
            settings: SettingsSource::Fixed,
            ..Config::default()
        };
        let mut state = State::new(&config, &mut event_loop, false).expect("headless state");
        state.add_tablet(&Tablet {
            name: "Pen Tablet".to_owned(),
            usb_id: Some(UsbId {
                vendor: VENDOR,
                product: PRODUCT,
            }),
            syspath: None,
        });

        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        state.add_client(server_end);

        let (id_tx, id_rx) = mpsc::channel();
        let client_thread = std::thread::spawn(move || {
            let conn = Connection::from_socket(client_end).expect("wayland connection");
            let (globals, mut queue) =
                registry_queue_init::<TabletClient>(&conn).expect("registry init");
            let qh = queue.handle();
            let seat: WlSeat = globals.bind(&qh, 1..=9, ()).expect("bind wl_seat");
            let manager: ZwpTabletManagerV2 =
                globals.bind(&qh, 1..=1, ()).expect("bind tablet manager");
            let _tablet_seat = manager.get_tablet_seat(&seat, &qh, ());
            let mut client = TabletClient::default();
            queue.roundtrip(&mut client).expect("tablet roundtrip");
            id_tx.send(client.id).expect("send tablet id");
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        let received = loop {
            if let Ok(received) = id_rx.try_recv() {
                break received;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for zwp_tablet_v2.id"
            );
            state
                .turn(&mut event_loop, Some(Duration::from_millis(5)))
                .expect("turn");
        };
        client_thread.join().expect("client thread");

        assert_eq!(received, Some((VENDOR, PRODUCT)));
    }
}
