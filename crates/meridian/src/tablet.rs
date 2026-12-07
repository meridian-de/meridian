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
use wayland_protocols::wp::tablet::zv2::server::zwp_tablet_tool_v2::Type;

use crate::{
    control::{PenAction, Response},
    geometry::{Logical, Point},
    pointer::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT},
    render::SurfaceHit,
    seat::{
        events::{ButtonState, InputTime},
        tablet::{Axes, Capabilities, Tablet, Tool},
    },
    state::State,
    touch::{Finger, Pressing},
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

fn made_up() -> (Tablet, Tool) {
    (
        Tablet {
            name: "Meridian pen tablet".to_owned(),
            usb_id: None,
            syspath: None,
        },
        Tool {
            kind: Type::Pen,
            serial: 0,
            wacom_id: 0,
            capabilities: Capabilities::PRESSURE | Capabilities::TILT,
        },
    )
}

fn axes(event: &impl TabletToolEventTrait) -> Axes {
    Axes {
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

fn tool(event: &impl TabletToolEventTrait) -> Tool {
    let tool = event.tool();
    let kind = match tool.tool_type() {
        Some(LibinputTool::Eraser) => Type::Eraser,
        Some(LibinputTool::Brush) => Type::Brush,
        Some(LibinputTool::Pencil) => Type::Pencil,
        Some(LibinputTool::Airbrush) => Type::Airbrush,
        Some(LibinputTool::Mouse) => Type::Mouse,
        Some(LibinputTool::Lens) => Type::Lens,
        _ => Type::Pen,
    };
    let mut capabilities = Capabilities::empty();
    capabilities.set(Capabilities::TILT, tool.has_tilt());
    capabilities.set(Capabilities::PRESSURE, tool.has_pressure());
    capabilities.set(Capabilities::DISTANCE, tool.has_distance());
    capabilities.set(Capabilities::ROTATION, tool.has_rotation());
    capabilities.set(Capabilities::SLIDER, tool.has_slider());
    capabilities.set(Capabilities::WHEEL, tool.has_wheel());
    Tool {
        kind,
        serial: tool.serial(),
        wacom_id: tool.tool_id(),
        capabilities,
    }
}

impl State {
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
        if self.stream_session.is_some() {
            self.input_at_pc();
            return Response::Done;
        }
        let (tablet, tool) = made_up();
        let time = InputTime::now();
        match action {
            PenAction::Near { x, y } => {
                self.add_tablet(&tablet);
                self.pen_near(&tablet, &tool, (x, y).into(), Axes::default(), time);
            }
            PenAction::MoveTo { x, y, pressure } => {
                let axes = Axes {
                    pressure: Some(pressure),
                    ..Axes::default()
                };
                self.pen_moved(&tool, (x, y).into(), axes, time);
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
        tablet: &Tablet,
        tool: &Tool,
        at: Point<f64, Logical>,
        axes: Axes,
        time: InputTime,
    ) {
        self.tool_near(tool, tablet);
        self.pointer_device_used();
        self.pointer_moved(at, time);
        let focus = self.drawn_on(tool, at);
        self.tool_moved(tool, focus, at, &axes, time);
    }

    fn pen_moved(&mut self, tool: &Tool, at: Point<f64, Logical>, axes: Axes, time: InputTime) {
        self.pointer_device_used();
        self.pointer_moved(at, time);
        // A tip clicking as the pointer drags through whatever is under it.
        let focus = if matches!(self.pen.tip, Some(Held::Pointer(_))) {
            None
        } else {
            self.drawn_on(tool, at)
        };
        self.tool_moved(tool, focus, at, &axes, time);
    }

    fn pen_tip(&mut self, tool: &Tool, down: bool, time: InputTime) {
        if down {
            let at = self.shell.pointer;
            let drawn = self.drawn_on(tool, at).is_some()
                && matches!(self.pressed_at(at, Pressing::Pen), Finger::Surface(..));
            if drawn {
                self.tool_tip(tool, true, time);
                self.pen.tip = Some(Held::Tablet);
            } else {
                self.pointer_button(BTN_LEFT, ButtonState::Pressed, time);
                self.pen.tip = Some(Held::Pointer(BTN_LEFT));
            }
            return;
        }
        match self.pen.tip.take() {
            Some(Held::Tablet) => self.tool_tip(tool, false, time),
            Some(Held::Pointer(button)) => {
                self.pointer_button(button, ButtonState::Released, time);
            }
            None => {}
        }
    }

    fn pen_button(&mut self, tool: &Tool, button: u32, state: ButtonState, time: InputTime) {
        if !self.tablets.knows(tool) {
            return;
        }
        let held = if state == ButtonState::Pressed {
            let drawn = match self.pen.tip {
                Some(held) => held == Held::Tablet,
                None => self.drawn_on(tool, self.shell.pointer).is_some(),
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
            Held::Tablet => self.tool_button(tool, button, state, time),
            Held::Pointer(button) => self.pointer_button(button, state, time),
        }
    }

    fn pen_away(&mut self, tool: &Tool, time: InputTime) {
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
        self.tool_away(tool, time);
    }

    fn drawn_on(&self, tool: &Tool, at: Point<f64, Logical>) -> Option<SurfaceHit> {
        self.surface_under(at)
            .filter(|(surface, _)| self.takes_tool(tool, surface))
    }
}
