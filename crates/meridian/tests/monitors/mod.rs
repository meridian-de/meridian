//! A Wayland server of nothing but wlr-output-management, whose two displays
//! list modes the way monitors do, which no headless output can. DP-1 is at
//! 2560x1440, DP-2 at 1920x1080 right of it. Custom modes fail, as they do
//! on most hardware.

use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource, WEnum,
    backend::{ClientData, ClientId},
    protocol::wl_output::Transform,
};

struct Mode {
    width: i32,
    height: i32,
    refresh: i32,
    preferred: bool,
}

struct Head {
    name: &'static str,
    description: &'static str,
    make: &'static str,
    model: &'static str,
    serial: &'static str,
    modes: &'static [Mode],
}

const fn mode(width: i32, height: i32, refresh: i32, preferred: bool) -> Mode {
    Mode {
        width,
        height,
        refresh,
        preferred,
    }
}

const HEADS: [Head; 2] = [
    Head {
        name: "DP-1",
        description: "Meridian Wide 27",
        make: "Meridian",
        model: "Wide 27",
        serial: "WIDE1",
        modes: &[
            mode(2560, 1440, 59951, true),
            mode(2560, 1440, 143_912, false),
            mode(1920, 1080, 60000, false),
            mode(1920, 1080, 50000, false),
            mode(1280, 720, 60000, false),
        ],
    },
    Head {
        name: "DP-2",
        description: "Meridian Office 24",
        make: "Meridian",
        model: "Office 24",
        serial: "OFFICE1",
        modes: &[
            mode(1920, 1080, 60000, true),
            mode(1920, 1080, 75000, false),
            mode(1680, 1050, 59954, false),
            mode(1280, 720, 60000, false),
        ],
    },
];

#[derive(Clone, Copy)]
struct HeadState {
    enabled: bool,
    mode: usize,
    x: i32,
    y: i32,
    transform: Transform,
    scale: f64,
}

struct Binding {
    manager: ZwlrOutputManagerV1,
    heads: Vec<ZwlrOutputHeadV1>,
    modes: Vec<Vec<ZwlrOutputModeV1>>,
}

struct Monitors {
    serial: u32,
    states: [HeadState; 2],
    bindings: Vec<Binding>,
}

struct Configuration {
    serial: u32,
    configured: [bool; 2],
    states: [HeadState; 2],
    custom: bool,
}

type Shared = Arc<Mutex<Configuration>>;

impl Monitors {
    fn send_state(&self, binding: &Binding, index: usize) {
        let head = &binding.heads[index];
        let state = self.states[index];
        if !head.is_alive() {
            return;
        }
        head.enabled(state.enabled.into());
        let mode = &binding.modes[index][state.mode];
        if state.enabled && mode.is_alive() {
            head.current_mode(mode);
            head.position(state.x, state.y);
            head.transform(state.transform);
            head.scale(state.scale);
        }
    }

    fn send_all_state(&mut self) {
        self.serial += 1;
        for binding in &self.bindings {
            for index in 0..HEADS.len() {
                self.send_state(binding, index);
            }
            binding.manager.done(self.serial);
        }
    }

    fn finish(
        &mut self,
        resource: &ZwlrOutputConfigurationV1,
        configuration: &Shared,
        commit: bool,
    ) {
        let configuration = configuration.lock().expect("the configuration");
        if configuration.serial != self.serial {
            resource.cancelled();
        } else if configuration.custom || !configuration.configured.iter().all(|&done| done) {
            resource.failed();
        } else {
            resource.succeeded();
            if commit {
                self.states = configuration.states;
                drop(configuration);
                self.send_all_state();
            }
        }
    }
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for Monitors {
    fn bind(
        state: &mut Self,
        handle: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        (): &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let version = manager.version();
        let mut binding = Binding {
            manager,
            heads: Vec::new(),
            modes: Vec::new(),
        };
        for (index, head) in HEADS.iter().enumerate() {
            let resource = client
                .create_resource::<ZwlrOutputHeadV1, usize, Self>(handle, version, index)
                .expect("a head");
            binding.manager.head(&resource);
            resource.name(head.name.to_owned());
            resource.description(head.description.to_owned());
            if version >= zwlr_output_head_v1::EVT_MAKE_SINCE {
                resource.make(head.make.to_owned());
                resource.model(head.model.to_owned());
                resource.serial_number(head.serial.to_owned());
            }
            let mut modes = Vec::new();
            for (number, mode) in head.modes.iter().enumerate() {
                let listed = client
                    .create_resource::<ZwlrOutputModeV1, (usize, usize), Self>(
                        handle,
                        version,
                        (index, number),
                    )
                    .expect("a mode");
                resource.mode(&listed);
                listed.size(mode.width, mode.height);
                listed.refresh(mode.refresh);
                if mode.preferred {
                    listed.preferred();
                }
                modes.push(listed);
            }
            binding.heads.push(resource);
            binding.modes.push(modes);
        }
        for index in 0..HEADS.len() {
            state.send_state(&binding, index);
        }
        binding.manager.done(state.serial);
        state.bindings.push(binding);
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for Monitors {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        (): &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    Arc::new(Mutex::new(Configuration {
                        serial,
                        configured: [false; 2],
                        states: state.states,
                        custom: false,
                    })),
                );
            }
            zwlr_output_manager_v1::Request::Stop => resource.finished(),
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, resource: &ZwlrOutputManagerV1, (): &()) {
        state
            .bindings
            .retain(|binding| binding.manager != *resource);
    }
}

// Heads and modes that are released are left alone, as they never change.
impl Dispatch<ZwlrOutputHeadV1, usize> for Monitors {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputHeadV1,
        _: zwlr_output_head_v1::Request,
        _: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, (usize, usize)> for Monitors {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputModeV1,
        _: zwlr_output_mode_v1::Request,
        _: &(usize, usize),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, Shared> for Monitors {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        configuration: &Shared,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let index_of = |head: &ZwlrOutputHeadV1| *head.data::<usize>().expect("one of the heads");
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let index = index_of(&head);
                {
                    let mut configuration = configuration.lock().expect("the configuration");
                    configuration.configured[index] = true;
                    configuration.states[index].enabled = true;
                }
                data_init.init(id, (Arc::clone(configuration), index));
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                let index = index_of(&head);
                let mut configuration = configuration.lock().expect("the configuration");
                configuration.configured[index] = true;
                configuration.states[index].enabled = false;
            }
            zwlr_output_configuration_v1::Request::Apply => {
                state.finish(resource, configuration, true);
            }
            zwlr_output_configuration_v1::Request::Test => {
                state.finish(resource, configuration, false);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, (Shared, usize)> for Monitors {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        (configuration, index): &(Shared, usize),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let mut configuration = configuration.lock().expect("the configuration");
        let state = &mut configuration.states[*index];
        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                match mode.data::<(usize, usize)>() {
                    Some(&(head, number)) if head == *index => state.mode = number,
                    _ => configuration.custom = true,
                }
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode { .. } => {
                configuration.custom = true;
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                (state.x, state.y) = (x, y);
            }
            zwlr_output_configuration_head_v1::Request::SetTransform {
                transform: WEnum::Value(transform),
            } => state.transform = transform,
            zwlr_output_configuration_head_v1::Request::SetScale { scale } => state.scale = scale,
            _ => {}
        }
    }
}

struct Connected;

impl ClientData for Connected {}

/// The server, serving on its own thread until dropped.
pub struct MonitorServer {
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MonitorServer {
    /// Serves on the socket at `path`.
    pub fn start(path: &Path) -> Self {
        let socket = ListeningSocket::bind_absolute(path.to_owned()).expect("a Wayland socket");
        let stopping = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stopping = Arc::clone(&stopping);
            move || serve(&socket, &stopping)
        });
        Self {
            stopping,
            thread: Some(thread),
        }
    }
}

impl Drop for MonitorServer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(socket: &ListeningSocket, stopping: &AtomicBool) {
    let mut display = Display::<Monitors>::new().expect("a Wayland display");
    display
        .handle()
        .create_global::<Monitors, ZwlrOutputManagerV1, ()>(4, ());
    let mut monitors = Monitors {
        serial: 1,
        states: [0, 2560].map(|x| HeadState {
            enabled: true,
            mode: 0,
            x,
            y: 0,
            transform: Transform::Normal,
            scale: 1.0,
        }),
        bindings: Vec::new(),
    };
    let patience = Timespec {
        tv_sec: 0,
        tv_nsec: 50_000_000,
    };
    while !stopping.load(Ordering::Relaxed) {
        {
            let clients = display.backend().poll_fd();
            let mut ready = [
                PollFd::new(socket, PollFlags::IN),
                PollFd::new(&clients, PollFlags::IN),
            ];
            poll(&mut ready, Some(&patience)).expect("polling the server");
        }
        while let Some(stream) = socket.accept().expect("a client") {
            display
                .handle()
                .insert_client(stream, Arc::new(Connected))
                .expect("a client");
        }
        display
            .dispatch_clients(&mut monitors)
            .expect("the clients' requests");
        display.flush_clients().expect("the server's events");
    }
}
