//! Drawing tablets: a pen moves the pointer as it goes, and draws in a
//! window whose client takes tablets, with its pressure, tilt and buttons.
//! Anywhere else, on frames, panels or clients that take no tablets, its tip
//! clicks as the pointer's left button and its buttons as the right and
//! middle ones.

use input::event::{
    EventTrait,
    pointer::ButtonState as LibinputButton,
    tablet_tool::{
        ProximityState, TabletToolEvent, TabletToolEventTrait, TabletToolType as LibinputTool,
        TipState,
    },
};
use smithay::{
    backend::input::{
        ButtonState, InputTime, TabletToolCapabilities, TabletToolDescriptor, TabletToolType,
    },
    input::tablet::{
        TabletDescriptor, TabletSeatTrait,
        tool::{
            AxisFrame, ButtonEvent, DownEvent, MotionEvent, ProximityInEvent, ProximityOutEvent,
            TabletToolHandle, UpEvent,
        },
    },
    reexports::wayland_server::Resource,
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{
    control::{PenAction, Response},
    pointer::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT},
    render::SurfaceHit,
    state::State,
    touch::Finger,
};

const BTN_STYLUS: u32 = 0x14b;
const BTN_STYLUS2: u32 = 0x14c;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Tablet,
    Pointer(u32),
}

/// What the pen holds down.
#[derive(Debug, Default)]
pub struct Pen {
    tip: Option<Held>,
    buttons: Vec<(u32, Held)>,
}

fn made_up() -> (TabletDescriptor, TabletToolDescriptor) {
    (
        TabletDescriptor {
            name: "Meridian pen tablet".to_owned(),
            usb_id: None,
            syspath: None,
        },
        TabletToolDescriptor {
            tool_type: TabletToolType::Pen,
            hardware_serial: 0,
            hardware_id_wacom: 0,
            capabilities: TabletToolCapabilities::PRESSURE | TabletToolCapabilities::TILT,
        },
    )
}

fn axes(event: &impl TabletToolEventTrait) -> AxisFrame {
    AxisFrame {
        pressure: event.pressure_has_changed().then(|| event.pressure()),
        distance: event.distance_has_changed().then(|| event.distance()),
        tilt: (event.tilt_x_has_changed() || event.tilt_y_has_changed())
            .then(|| (event.tilt_x(), event.tilt_y())),
        rotation: event.rotation_has_changed().then(|| event.rotation()),
        slider: event.slider_has_changed().then(|| event.slider_position()),
        wheel: event
            .wheel_has_changed()
            .then(|| (event.wheel_delta(), event.wheel_delta_discrete() as i32)),
    }
}

fn tool(event: &impl TabletToolEventTrait) -> TabletToolDescriptor {
    let tool = event.tool();
    let tool_type = match tool.tool_type() {
        Some(LibinputTool::Pen) => TabletToolType::Pen,
        Some(LibinputTool::Eraser) => TabletToolType::Eraser,
        Some(LibinputTool::Brush) => TabletToolType::Brush,
        Some(LibinputTool::Pencil) => TabletToolType::Pencil,
        Some(LibinputTool::Airbrush) => TabletToolType::Airbrush,
        Some(LibinputTool::Mouse) => TabletToolType::Mouse,
        Some(LibinputTool::Lens) => TabletToolType::Lens,
        Some(LibinputTool::Totem) => TabletToolType::Totem,
        _ => TabletToolType::Unknown,
    };
    let mut capabilities = TabletToolCapabilities::empty();
    capabilities.set(TabletToolCapabilities::TILT, tool.has_tilt());
    capabilities.set(TabletToolCapabilities::PRESSURE, tool.has_pressure());
    capabilities.set(TabletToolCapabilities::DISTANCE, tool.has_distance());
    capabilities.set(TabletToolCapabilities::ROTATION, tool.has_rotation());
    capabilities.set(TabletToolCapabilities::SLIDER, tool.has_slider());
    capabilities.set(TabletToolCapabilities::WHEEL, tool.has_wheel());
    TabletToolDescriptor {
        tool_type,
        hardware_serial: tool.serial(),
        hardware_id_wacom: tool.tool_id(),
        capabilities,
    }
}

impl State {
    pub(crate) fn add_tablet(&mut self, tablet: &TabletDescriptor) {
        self.seat.tablet_seat().add_wp_tablet(&self.display, tablet);
    }

    pub(crate) fn remove_tablet(&mut self, tablet: &TabletDescriptor) {
        let seat = self.seat.tablet_seat();
        seat.remove_tablet(tablet);
        if seat.count_tablets() == 0 {
            seat.clear_tools();
        }
    }

    pub(crate) fn pen_input(&mut self, event: TabletToolEvent) {
        let time = InputTime::from_micros(event.time_usec());
        match event {
            TabletToolEvent::Proximity(event) => match event.proximity_state() {
                ProximityState::In => {
                    let tablet = crate::input::tablet_of(&event.device());
                    let at = self.pen_at(&event);
                    self.pen_near(&tablet, &tool(&event), at, axes(&event), time);
                }
                ProximityState::Out => self.pen_away(&tool(&event), time),
            },
            TabletToolEvent::Axis(event) => {
                let at = self.pen_at(&event);
                self.pen_moved(&tool(&event), at, axes(&event), time);
            }
            TabletToolEvent::Tip(event) => {
                let down = event.tip_state() == TipState::Down;
                self.pen_tip(&tool(&event), down, time);
            }
            TabletToolEvent::Button(event) => {
                let state = match event.button_state() {
                    LibinputButton::Pressed => ButtonState::Pressed,
                    LibinputButton::Released => ButtonState::Released,
                };
                self.pen_button(&tool(&event), event.button(), state, time);
            }
            _ => {}
        }
    }

    pub(crate) fn inject_pen(&mut self, action: PenAction) -> Response {
        let (tablet, tool) = made_up();
        let time = InputTime::now();
        match action {
            PenAction::Near { x, y } => {
                if self.seat.tablet_seat().get_tablet(&tablet).is_none() {
                    self.add_tablet(&tablet);
                }
                self.pen_near(&tablet, &tool, (x, y).into(), AxisFrame::new(), time);
            }
            PenAction::MoveTo { x, y, pressure } => {
                let frame = AxisFrame {
                    pressure: Some(pressure),
                    ..AxisFrame::new()
                };
                self.pen_moved(&tool, (x, y).into(), frame, time);
            }
            PenAction::Tip(down) => self.pen_tip(&tool, down, time),
            PenAction::Button { button, pressed } => {
                let state = if pressed {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                };
                self.pen_button(&tool, button, state, time);
            }
            PenAction::Away => self.pen_away(&tool, time),
        }
        Response::Done
    }

    fn pen_at(&self, event: &(impl TabletToolEventTrait + EventTrait)) -> Point<f64, Logical> {
        if self.display_pens.contains(event.device().sysname())
            && let Some(at) = self.touched_at((event.x_transformed(1), event.y_transformed(1)))
        {
            return at;
        }
        let bounds = self.layout_bounds();
        let across: Point<f64, Logical> = (
            event.x_transformed(bounds.size.w.cast_unsigned()),
            event.y_transformed(bounds.size.h.cast_unsigned()),
        )
            .into();
        across + bounds.loc.to_f64()
    }

    fn pen_near(
        &mut self,
        tablet: &TabletDescriptor,
        tool: &TabletToolDescriptor,
        at: Point<f64, Logical>,
        frame: AxisFrame,
        time: InputTime,
    ) {
        let seat = self.seat.tablet_seat();
        let Some(tablet) = seat.get_tablet(tablet) else {
            return;
        };
        let display = self.display.clone();
        let tool = seat
            .get_tool(tool)
            .unwrap_or_else(|| seat.add_wp_tool(self, &display, tool));
        self.pointer_moved(at, time);
        let focus = self.drawn_on(&tool, at);
        let event = ProximityInEvent {
            location: at,
            axis: Some(frame),
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        tool.proximity_in(self, focus, tablet, &event);
        tool.frame(self, time);
    }

    fn pen_moved(
        &mut self,
        tool: &TabletToolDescriptor,
        at: Point<f64, Logical>,
        frame: AxisFrame,
        time: InputTime,
    ) {
        self.pointer_moved(at, time);
        let Some(tool) = self.seat.tablet_seat().get_tool(tool) else {
            return;
        };
        // A tip clicking as the pointer drags through whatever is under it.
        let focus = if matches!(self.pen.tip, Some(Held::Pointer(_))) {
            None
        } else {
            self.drawn_on(&tool, at)
        };
        tool.axis(self, frame);
        let event = MotionEvent {
            location: at,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        tool.motion(self, focus, &event);
        tool.frame(self, time);
    }

    fn pen_tip(&mut self, tool: &TabletToolDescriptor, down: bool, time: InputTime) {
        let tool = self.seat.tablet_seat().get_tool(tool);
        if down {
            let at = self.shell.pointer;
            let drawn = tool
                .as_ref()
                .and_then(|tool| self.drawn_on(tool, at))
                .is_some()
                && matches!(self.finger_at(at), Finger::Surface(..));
            if let (true, Some(tool)) = (drawn, &tool) {
                let serial = SERIAL_COUNTER.next_serial();
                tool.down(self, &DownEvent { serial, time });
                tool.frame(self, time);
                self.pen.tip = Some(Held::Tablet);
            } else {
                self.pointer_button(BTN_LEFT, ButtonState::Pressed, time);
                self.pen.tip = Some(Held::Pointer(BTN_LEFT));
            }
            return;
        }
        match self.pen.tip.take() {
            Some(Held::Tablet) => {
                if let Some(tool) = tool {
                    let serial = SERIAL_COUNTER.next_serial();
                    tool.up(self, &UpEvent { serial, time });
                    tool.frame(self, time);
                }
            }
            Some(Held::Pointer(button)) => {
                self.pointer_button(button, ButtonState::Released, time);
            }
            None => {}
        }
    }

    fn pen_button(
        &mut self,
        tool: &TabletToolDescriptor,
        button: u32,
        state: ButtonState,
        time: InputTime,
    ) {
        let Some(tool) = self.seat.tablet_seat().get_tool(tool) else {
            return;
        };
        let held = if state == ButtonState::Pressed {
            let drawn = match self.pen.tip {
                Some(held) => held == Held::Tablet,
                None => self.drawn_on(&tool, self.shell.pointer).is_some(),
            };
            let held = if drawn {
                Held::Tablet
            } else {
                match button {
                    BTN_STYLUS => Held::Pointer(BTN_RIGHT),
                    BTN_STYLUS2 => Held::Pointer(BTN_MIDDLE),
                    _ => return,
                }
            };
            self.pen.buttons.push((button, held));
            held
        } else {
            let Some(index) = self
                .pen
                .buttons
                .iter()
                .position(|(held, _)| *held == button)
            else {
                return;
            };
            self.pen.buttons.remove(index).1
        };
        match held {
            Held::Tablet => {
                let event = ButtonEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    button,
                    state,
                    time,
                };
                tool.button(self, &event);
                tool.frame(self, time);
            }
            Held::Pointer(button) => self.pointer_button(button, state, time),
        }
    }

    fn pen_away(&mut self, tool: &TabletToolDescriptor, time: InputTime) {
        let pen = std::mem::take(&mut self.pen);
        for held in pen
            .tip
            .into_iter()
            .chain(pen.buttons.into_iter().map(|(_, held)| held))
        {
            if let Held::Pointer(button) = held {
                self.pointer_button(button, ButtonState::Released, time);
            }
        }
        if let Some(tool) = self.seat.tablet_seat().get_tool(tool) {
            let serial = SERIAL_COUNTER.next_serial();
            tool.proximity_out(self, &ProximityOutEvent { serial, time });
            tool.frame(self, time);
        }
    }

    fn drawn_on(
        &self,
        tool: &TabletToolHandle<Self>,
        at: Point<f64, Logical>,
    ) -> Option<SurfaceHit> {
        let hit = self.surface_under(at)?;
        let client = self.display.get_client(hit.0.id()).ok()?;
        tool.client_tools(&client).next().is_some().then_some(hit)
    }
}
