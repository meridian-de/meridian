//! The frames of a display as the compositor hands them over.

use std::{
    io,
    os::fd::{BorrowedFd, OwnedFd},
    time::{Duration, Instant},
};

use meridian_video::gpu::Planes;

use crate::net::wire::WantedDisplay;
use rustix::{
    event::{PollFd, PollFlags, poll},
    io::Errno,
    time::{ClockId, Timespec, clock_gettime},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::WaylandError,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
    },
};

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        clippy::single_component_path_imports,
        reason = "wayland-scanner's code needs these in scope, where an expect is never fulfilled"
    )]

    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-frames-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-frames-v1.xml");
}

use protocol::{
    meridian_frames_v1::{self, MeridianFramesV1},
    meridian_output_frames_v1::{self, MeridianOutputFramesV1},
};

#[derive(Debug, thiserror::Error)]
pub enum FramesError {
    #[error("cannot reach the compositor: {0}")]
    Connect(String),
    #[error("the compositor lacks {0}")]
    Missing(&'static str),
    #[error("there is no display named {0}")]
    NoDisplay(String),
    #[error("{0} gives no frames: it is a real display, or something already takes them")]
    Refused(String),
    #[error("lost the compositor")]
    Lost,
    #[error("the compositor did not tell which GPU the images are on")]
    NoDevice,
}

/// What changed apart from frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Every image has been told.
    Images,
    /// The images are gone; new ones follow.
    Reset,
    /// No more frames will come.
    Stopped,
    /// A window holds the pointer in place, or no longer does.
    PointerHeld(bool),
}

/// A frame the compositor drew.
pub struct Frame {
    pub serial: u32,
    pub image: usize,
    /// Signals when the GPU is done with it, if it may not be yet.
    pub fence: Option<OwnedFd>,
    /// When the display's clock shows it, on the monotonic clock.
    pub shown: Duration,
    /// When it was heard of.
    pub told: Instant,
    /// How long after that the clock shows it, zero if it had.
    pub shown_after_told: Duration,
}

pub struct FrameSource {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    taker: MeridianOutputFramesV1,
    display: String,
}

#[derive(Default)]
struct State {
    display: Option<String>,
    outputs: Vec<(WlOutput, String)>,
    device: Option<u64>,
    images: Vec<Planes>,
    events: Vec<Event>,
    frames: Vec<Frame>,
    fence: Option<OwnedFd>,
}

fn monotonic() -> Duration {
    let now = clock_gettime(ClockId::Monotonic);
    Duration::new(now.tv_sec.cast_unsigned(), now.tv_nsec as u32)
}

impl FrameSource {
    /// Starts taking the frames of the display named `name`.
    ///
    /// # Errors
    /// When there is no compositor, or it has no such display.
    pub fn open(name: &str) -> Result<Self, FramesError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| FramesError::Connect(error.to_string()))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| FramesError::Connect(error.to_string()))?;
        let handle = queue.handle();
        let mut state = State::default();
        for global in globals.contents().clone_list() {
            if global.interface == WlOutput::interface().name {
                let output =
                    globals
                        .registry()
                        .bind(global.name, global.version.min(4), &handle, ());
                state.outputs.push((output, String::new()));
            }
        }
        let manager: MeridianFramesV1 = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| FramesError::Missing("meridian_frames_v1"))?;
        queue.roundtrip(&mut state).map_err(|_| FramesError::Lost)?;
        let output = state
            .outputs
            .iter()
            .find(|(_, named)| named == name)
            .map(|(output, _)| output.clone())
            .ok_or_else(|| FramesError::NoDisplay(name.to_owned()))?;
        let taker = manager.get_output(&output, &handle, ());
        connection.flush().map_err(|_| FramesError::Lost)?;
        queue
            .dispatch_pending(&mut state)
            .map_err(|_| FramesError::Lost)?;
        Ok(Self {
            connection,
            queue,
            state,
            taker,
            display: name.to_owned(),
        })
    }

    /// The number of the GPU the session draws on.
    ///
    /// # Errors
    /// When there is no compositor, or it does not say.
    pub fn gpu_of_session() -> Result<u64, FramesError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| FramesError::Connect(error.to_string()))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| FramesError::Connect(error.to_string()))?;
        let mut state = State::default();
        let _manager: MeridianFramesV1 = globals
            .bind(&queue.handle(), 1..=1, ())
            .map_err(|_| FramesError::Missing("meridian_frames_v1"))?;
        queue.roundtrip(&mut state).map_err(|_| FramesError::Lost)?;
        state.device.ok_or(FramesError::NoDevice)
    }

    /// Moves the session to a display as `wanted` and starts taking its frames.
    ///
    /// # Errors
    /// When there is no compositor, or it cannot make the display.
    pub fn take_session(wanted: &WantedDisplay) -> Result<Self, FramesError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| FramesError::Connect(error.to_string()))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| FramesError::Connect(error.to_string()))?;
        let handle = queue.handle();
        let mut state = State::default();
        let manager: MeridianFramesV1 = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| FramesError::Missing("meridian_frames_v1"))?;
        let taker = manager.take_session(
            wanted.width,
            wanted.height,
            wanted.millihertz,
            u32::from(wanted.scale),
            &handle,
            (),
        );
        queue.roundtrip(&mut state).map_err(|_| FramesError::Lost)?;
        let display = state
            .display
            .clone()
            .ok_or_else(|| FramesError::NoDisplay("for the stream".to_owned()))?;
        Ok(Self {
            connection,
            queue,
            state,
            taker,
            display,
        })
    }

    /// The name of the display.
    pub fn display(&self) -> &str {
        &self.display
    }

    /// Makes the display the session was moved to what is `wanted` now.
    pub fn fit(&self, wanted: &WantedDisplay) {
        self.taker.fit(
            wanted.width,
            wanted.height,
            wanted.millihertz,
            u32::from(wanted.scale),
        );
        if self.connection.flush().is_err() {
            tracing::warn!("lost the compositor changing the display");
        }
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.state.events)
    }

    /// The frames heard of since the last call, oldest first.
    pub fn take_frames(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.state.frames)
    }

    pub fn images(&self) -> &[Planes] {
        &self.state.images
    }

    /// The number of the GPU the images are on.
    ///
    /// # Errors
    /// When the compositor did not say.
    pub fn device(&self) -> Result<u64, FramesError> {
        self.state.device.ok_or(FramesError::NoDevice)
    }

    pub fn release(&self, serial: u32) {
        self.taker.release(serial);
        if self.connection.flush().is_err() {
            tracing::warn!("lost the compositor releasing a frame");
        }
    }

    /// Moves the display's refreshes: `period_ns` apart, if not zero, and
    /// `shift_ns` later.
    pub fn steer(&self, period_ns: u32, shift_ns: i32) {
        self.taker.steer(period_ns, shift_ns);
        if self.connection.flush().is_err() {
            tracing::warn!("lost the compositor moving its refreshes");
        }
    }

    /// Waits until the compositor tells something or `input` can be read, no
    /// longer than `within` if any: whether it can.
    ///
    /// # Errors
    /// When the compositor is gone.
    pub fn wait(
        &mut self,
        input: BorrowedFd<'_>,
        within: Option<Duration>,
    ) -> Result<bool, FramesError> {
        self.connection.flush().map_err(|_| FramesError::Lost)?;
        let Some(guard) = self.queue.prepare_read() else {
            self.dispatch()?;
            return Ok(false);
        };
        let connection = guard.connection_fd();
        let mut fds = [
            PollFd::new(&connection, PollFlags::IN),
            PollFd::new(&input, PollFlags::IN),
        ];
        let timeout = within.map(|within| Timespec {
            tv_sec: i64::try_from(within.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(within.subsec_nanos()),
        });
        loop {
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => break,
                Err(Errno::INTR) => {}
                Err(_) => return Err(FramesError::Lost),
            }
        }
        let (heard, asked) = (!fds[0].revents().is_empty(), !fds[1].revents().is_empty());
        if heard {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(FramesError::Lost),
            }
        }
        self.dispatch()?;
        Ok(asked)
    }

    fn dispatch(&mut self) -> Result<(), FramesError> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map(|_| ())
            .map_err(|_| FramesError::Lost)
    }
}

impl Drop for FrameSource {
    fn drop(&mut self) {
        self.taker.destroy();
        let _ = self.queue.roundtrip(&mut self.state);
    }
}

impl Dispatch<MeridianOutputFramesV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &MeridianOutputFramesV1,
        event: meridian_output_frames_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            meridian_output_frames_v1::Event::Display { name } => state.display = Some(name),
            meridian_output_frames_v1::Event::Device { device } => {
                state.device = device.try_into().ok().map(u64::from_ne_bytes);
            }
            meridian_output_frames_v1::Event::Image {
                width,
                height,
                fourcc,
                modifier_hi,
                modifier_lo,
                ..
            } => state.images.push(Planes {
                fourcc,
                modifier: u64::from(modifier_hi) << 32 | u64::from(modifier_lo),
                width,
                height,
                planes: Vec::new(),
            }),
            meridian_output_frames_v1::Event::Plane { fd, offset, stride } => {
                if let Some(image) = state.images.last_mut() {
                    image.planes.push((fd, offset, stride));
                }
            }
            meridian_output_frames_v1::Event::Done => state.events.push(Event::Images),
            meridian_output_frames_v1::Event::Reset => {
                state.images.clear();
                state.frames.clear();
                state.events.push(Event::Reset);
            }
            meridian_output_frames_v1::Event::Fence { fd } => state.fence = Some(fd),
            meridian_output_frames_v1::Event::Frame {
                serial,
                image,
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let shown =
                    Duration::new(u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo), tv_nsec);
                state.frames.push(Frame {
                    serial,
                    image: image as usize,
                    fence: state.fence.take(),
                    shown,
                    told: Instant::now(),
                    shown_after_told: shown.saturating_sub(monotonic()),
                });
            }
            meridian_output_frames_v1::Event::Stopped => state.events.push(Event::Stopped),
            meridian_output_frames_v1::Event::PointerHeld { held } => {
                state.events.push(Event::PointerHeld(held != 0));
            }
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some((_, named)) = state.outputs.iter_mut().find(|(known, _)| known == output)
        {
            *named = name;
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<MeridianFramesV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &MeridianFramesV1,
        event: <MeridianFramesV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_frames_v1::Event::Device { device } = event;
        state.device = device.try_into().ok().map(u64::from_ne_bytes);
    }
}
