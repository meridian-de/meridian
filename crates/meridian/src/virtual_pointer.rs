//! wlr-virtual-pointer: a client moving the pointer, pressing its buttons and
//! scrolling as a device would, taken the same way as real input.

use std::sync::Mutex;

use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, InputTime},
    input::pointer::AxisFrame,
    output::Output,
    reexports::{
        wayland_protocols_wlr::virtual_pointer::v1::server::{
            zwlr_virtual_pointer_manager_v1::{self, ZwlrVirtualPointerManagerV1},
            zwlr_virtual_pointer_v1::{self, ZwlrVirtualPointerV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, WEnum, protocol::wl_pointer},
    },
    utils::{Logical, Point, Rectangle},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{security::unsandboxed, shell::output_area, state::State};

const VERSION: u32 = 2;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwlrVirtualPointerManagerV1, _>(VERSION, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwlrVirtualPointerManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrVirtualPointerManagerV1>,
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

impl Dispatch2<ZwlrVirtualPointerManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrVirtualPointerManagerV1,
        request: zwlr_virtual_pointer_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let (id, output) = match request {
            zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointer { id, .. } => (id, None),
            zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointerWithOutput {
                id,
                output,
                ..
            } => (id, output.as_ref().and_then(Output::from_resource)),
            _ => return,
        };
        data_init.init(
            id,
            VirtualPointer {
                output,
                axes: Mutex::new(None),
            },
        );
    }
}

#[derive(Debug)]
struct VirtualPointer {
    output: Option<Output>,
    /// Scrolling told since the last frame.
    axes: Mutex<Option<AxisFrame>>,
}

impl VirtualPointer {
    fn scrolled(&self, time: u32, change: impl FnOnce(AxisFrame) -> AxisFrame) {
        let mut axes = self.axes.lock().unwrap();
        let frame = axes
            .take()
            .unwrap_or_else(|| AxisFrame::new(InputTime::from_millis(time)));
        *axes = Some(change(frame));
    }

    fn span(&self, state: &State) -> Rectangle<i32, Logical> {
        match &self.output {
            Some(output) if state.enabled(output) => output_area(output),
            _ => state.layout_bounds(),
        }
    }
}

impl Dispatch2<ZwlrVirtualPointerV1, State> for VirtualPointer {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrVirtualPointerV1,
        request: zwlr_virtual_pointer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_virtual_pointer_v1::Request;
        match request {
            Request::Motion { time, dx, dy } => {
                let bounds = state.layout_bounds().to_f64();
                let moved = state.shell.pointer + Point::from((dx, dy));
                let clamped = Point::from((
                    moved
                        .x
                        .clamp(bounds.loc.x, bounds.loc.x + bounds.size.w - 1.0),
                    moved
                        .y
                        .clamp(bounds.loc.y, bounds.loc.y + bounds.size.h - 1.0),
                ));
                state.pointer_moved(clamped, InputTime::from_millis(time));
            }
            Request::MotionAbsolute {
                time,
                x,
                y,
                x_extent,
                y_extent,
            } => {
                if x_extent == 0 || y_extent == 0 {
                    return;
                }
                let span = self.span(state).to_f64();
                let at = Point::from((
                    span.loc.x + span.size.w * f64::from(x) / f64::from(x_extent),
                    span.loc.y + span.size.h * f64::from(y) / f64::from(y_extent),
                ));
                state.pointer_moved(at, InputTime::from_millis(time));
            }
            Request::Button {
                time,
                button,
                state: pressed,
            } => {
                let pressed = match pressed {
                    WEnum::Value(wl_pointer::ButtonState::Pressed) => ButtonState::Pressed,
                    _ => ButtonState::Released,
                };
                state.pointer_button(button, pressed, InputTime::from_millis(time));
            }
            Request::Axis { time, axis, value } => {
                if let Some(axis) = axis_of(axis) {
                    self.scrolled(time, |frame| frame.value(axis, value));
                }
            }
            Request::AxisSource { axis_source } => {
                let source = match axis_source {
                    WEnum::Value(wl_pointer::AxisSource::Finger) => AxisSource::Finger,
                    WEnum::Value(wl_pointer::AxisSource::Continuous) => AxisSource::Continuous,
                    WEnum::Value(wl_pointer::AxisSource::WheelTilt) => AxisSource::WheelTilt,
                    _ => AxisSource::Wheel,
                };
                self.scrolled(0, |frame| frame.source(source));
            }
            Request::AxisStop { time, axis } => {
                if let Some(axis) = axis_of(axis) {
                    self.scrolled(time, |frame| frame.stop(axis));
                }
            }
            Request::AxisDiscrete {
                time,
                axis,
                value,
                discrete,
            } => {
                if let Some(axis) = axis_of(axis) {
                    self.scrolled(time, |frame| {
                        frame.value(axis, value).v120(axis, discrete * 120)
                    });
                }
            }
            Request::Frame => {
                if let Some(frame) = self.axes.lock().unwrap().take() {
                    state.pointer_scrolled(frame);
                }
            }
            _ => {}
        }
    }
}

fn axis_of(axis: WEnum<wl_pointer::Axis>) -> Option<Axis> {
    match axis {
        WEnum::Value(wl_pointer::Axis::HorizontalScroll) => Some(Axis::Horizontal),
        WEnum::Value(wl_pointer::Axis::VerticalScroll) => Some(Axis::Vertical),
        _ => None,
    }
}

impl State {
    pub(crate) fn layout_bounds(&self) -> Rectangle<i32, Logical> {
        self.shell
            .outputs
            .iter()
            .map(output_area)
            .reduce(Rectangle::merge)
            .unwrap_or_default()
    }
}
