//! Clients setting up the displays, as `wlr-randr` and `wlopm` do: each call
//! connects, does its one thing, and waits for the answer.

use std::{collections::HashMap, os::unix::net::UnixStream};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_output::{self, Transform, WlOutput},
        wl_registry,
    },
};
use wayland_protocols_wlr::{
    output_management::v1::client::{
        zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1,
        zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
        zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
        zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
        zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
    },
    output_power_management::v1::client::{
        zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
        zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
    },
};

/// A display, as a client managing them is told of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    pub name: String,
    pub enabled: bool,
    /// Width, height and refresh in millihertz of each mode.
    pub modes: Vec<(i32, i32, i32)>,
    pub current: Option<(i32, i32, i32)>,
    pub position: (i32, i32),
    pub scale: f64,
    pub transform: Option<Transform>,
}

/// What to ask of one display; the others are left as they are.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub off: bool,
    pub position: Option<(i32, i32)>,
    pub scale: Option<f64>,
    pub transform: Option<Transform>,
    /// A width and height to show, at a rate of the display's choosing.
    pub custom_mode: Option<(i32, i32)>,
    pub variable_refresh_rate: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Default)]
struct Head {
    display: Option<Display>,
    modes: Vec<ObjectId>,
    current_mode: Option<ObjectId>,
}

#[derive(Default)]
struct Manager {
    heads: Vec<(ZwlrOutputHeadV1, Head)>,
    modes: HashMap<ObjectId, (ZwlrOutputModeV1, (i32, i32, i32))>,
    serial: Option<u32>,
    outcome: Option<Outcome>,
}

impl Manager {
    fn listing(&self) -> Vec<Display> {
        self.heads
            .iter()
            .filter_map(|(_, head)| {
                let mut display = head.display.clone()?;
                display.modes = head
                    .modes
                    .iter()
                    .filter_map(|id| self.modes.get(id).map(|(_, mode)| *mode))
                    .collect();
                display.current = head
                    .current_mode
                    .as_ref()
                    .filter(|_| display.enabled)
                    .and_then(|id| self.modes.get(id).map(|(_, mode)| *mode));
                Some(display)
            })
            .collect()
    }
}

fn connect(stream: UnixStream) -> (EventQueue<Manager>, ZwlrOutputManagerV1, Manager) {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Manager>(&connection).expect("the globals");
    let manager: ZwlrOutputManagerV1 = globals
        .bind(&queue.handle(), 1..=4, ())
        .expect("zwlr_output_manager_v1");
    let mut state = Manager::default();
    while state.serial.is_none() {
        queue
            .blocking_dispatch(&mut state)
            .expect("the displays listed");
    }
    (queue, manager, state)
}

/// Every display, as listed.
pub fn list(stream: UnixStream) -> Vec<Display> {
    connect(stream).2.listing()
}

/// Asks for a display to change, applying it or only testing it.
pub fn configure(stream: UnixStream, name: &str, ask: &Ask, test: bool) -> Outcome {
    let (mut queue, manager, mut state) = connect(stream);
    let handle = queue.handle();
    let configuration =
        manager.create_configuration(state.serial.expect("listed above"), &handle, ());
    for (head, listed) in &state.heads {
        let Some(display) = &listed.display else {
            continue;
        };
        let asked = display.name == name;
        if (asked && ask.off) || (!asked && !display.enabled) {
            configuration.disable_head(head);
            continue;
        }
        let configured = configuration.enable_head(head, &handle, ());
        if !asked {
            continue;
        }
        if let Some((x, y)) = ask.position {
            configured.set_position(x, y);
        }
        if let Some(scale) = ask.scale {
            configured.set_scale(scale);
        }
        if let Some(transform) = ask.transform {
            configured.set_transform(transform);
        }
        if let Some((width, height)) = ask.custom_mode {
            configured.set_custom_mode(width, height, 0);
        }
        if let Some(on) = ask.variable_refresh_rate {
            configured.set_adaptive_sync(if on {
                zwlr_output_head_v1::AdaptiveSyncState::Enabled
            } else {
                zwlr_output_head_v1::AdaptiveSyncState::Disabled
            });
        }
    }
    if test {
        configuration.test();
    } else {
        configuration.apply();
    }
    while state.outcome.is_none() {
        queue.blocking_dispatch(&mut state).expect("an answer");
    }
    configuration.destroy();
    let _ = queue.roundtrip(&mut state);
    state.outcome.unwrap()
}

impl Dispatch<ZwlrOutputManagerV1, ()> for Manager {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => {
                state.heads.push((head, Head::default()));
            }
            zwlr_output_manager_v1::Event::Done { serial } => state.serial = Some(serial),
            _ => {}
        }
    }

    event_created_child!(Manager, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for Manager {
    fn event(
        state: &mut Self,
        resource: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event;
        let Some((_, head)) = state.heads.iter_mut().find(|(known, _)| known == resource) else {
            return;
        };
        let display = head.display.get_or_insert_with(|| Display {
            name: String::new(),
            enabled: false,
            modes: Vec::new(),
            current: None,
            position: (0, 0),
            scale: 1.0,
            transform: None,
        });
        match event {
            Event::Name { name } => display.name = name,
            Event::Enabled { enabled } => display.enabled = enabled != 0,
            Event::Mode { mode } => head.modes.push(mode.id()),
            Event::CurrentMode { mode } => head.current_mode = Some(mode.id()),
            Event::Position { x, y } => display.position = (x, y),
            Event::Scale { scale } => display.scale = scale,
            Event::Transform {
                transform: WEnum::Value(transform),
            } => display.transform = Some(transform),
            Event::Finished => {
                state.heads.retain(|(known, _)| known != resource);
            }
            _ => {}
        }
    }

    event_created_child!(Manager, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for Manager {
    fn event(
        state: &mut Self,
        resource: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (_, mode) = state
            .modes
            .entry(resource.id())
            .or_insert_with(|| (resource.clone(), (0, 0, 0)));
        match event {
            zwlr_output_mode_v1::Event::Size { width, height } => {
                (mode.0, mode.1) = (width, height);
            }
            zwlr_output_mode_v1::Event::Refresh { refresh } => mode.2 = refresh,
            zwlr_output_mode_v1::Event::Finished => {
                state.modes.remove(&resource.id());
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for Manager {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.outcome = match event {
            zwlr_output_configuration_v1::Event::Succeeded => Some(Outcome::Succeeded),
            zwlr_output_configuration_v1::Event::Failed => Some(Outcome::Failed),
            zwlr_output_configuration_v1::Event::Cancelled => Some(Outcome::Cancelled),
            _ => state.outcome,
        };
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for Manager {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: <ZwlrOutputConfigurationHeadV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Manager {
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

/// Turns a display dark or lit; whether the compositor would.
pub fn set_power(stream: UnixStream, name: &str, on: bool) -> bool {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Power>(&connection).expect("the globals");
    let handle = queue.handle();
    let manager: ZwlrOutputPowerManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("zwlr_output_power_manager_v1");
    let mut power = Power::default();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let _: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
        }
    }
    queue.roundtrip(&mut power).expect("the outputs named");
    // An output out of the layout is not advertised, so cannot be named.
    let Some(output) = power
        .outputs
        .iter()
        .find(|(_, named)| named == name)
        .map(|(output, _)| output.clone())
    else {
        return false;
    };
    let control = manager.get_output_power(&output, &handle, ());
    queue.roundtrip(&mut power).expect("the power told");
    if !power.failed {
        control.set_mode(if on {
            zwlr_output_power_v1::Mode::On
        } else {
            zwlr_output_power_v1::Mode::Off
        });
        queue.roundtrip(&mut power).expect("the power set");
    }
    !power.failed
}

#[derive(Default)]
struct Power {
    outputs: Vec<(WlOutput, String)>,
    failed: bool,
}

impl Dispatch<WlOutput, ()> for Power {
    fn event(
        power: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            power.outputs.push((output.clone(), name));
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, ()> for Power {
    fn event(
        power: &mut Self,
        _: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_power_v1::Event::Failed = event {
            power.failed = true;
        }
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for Power {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputPowerManagerV1,
        _: <ZwlrOutputPowerManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Power {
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
