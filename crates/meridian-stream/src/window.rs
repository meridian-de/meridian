//! A fullscreen window showing decoded buffers as they are: handed over
//! without a copy, turned as the display is, in the colors a stream holds.

use std::{
    fs::File,
    io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::FileExt,
    },
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, poll},
    io::Errno,
    time::Timespec,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_output::{self, Transform, WlOutput},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{Format as ShmFormat, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    wp::{
        color_representation::v1::client::{
            wp_color_representation_manager_v1::{self, WpColorRepresentationManagerV1},
            wp_color_representation_surface_v1::{
                Coefficients, Range, WpColorRepresentationSurfaceV1,
            },
        },
        linux_dmabuf::zv1::client::{
            zwp_linux_buffer_params_v1::{self, Flags, ZwpLinuxBufferParamsV1},
            zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
            zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
        },
        presentation_time::client::{
            wp_presentation::WpPresentation,
            wp_presentation_feedback::{self, Kind, WpPresentationFeedback},
        },
        viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
};

use meridian_protocols::stream_workspace::client as protocol;
use meridian_video::decode::DecodeBuffers;

use protocol::{
    meridian_stream_workspace_v1::{self, MeridianStreamWorkspaceV1},
    meridian_stream_workspaces_v1::MeridianStreamWorkspacesV1,
};

/// What the user asked of the stream's workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Disconnect,
    Connect,
    /// To end it, answering its question or closing it once lost.
    End,
}

#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    #[error("cannot reach the compositor: {0}")]
    Connect(String),
    #[error("the compositor lacks {0}")]
    Missing(&'static str),
    #[error("lost the compositor")]
    Lost,
    #[error("the window was closed")]
    Closed,
}

/// What happened to a picture shown.
#[derive(Debug, Clone, Copy)]
pub struct Presented {
    /// Which picture, by the number it was shown with.
    pub picture: u64,
    pub at: Instant,
    /// When it went on the display, on the monotonic clock in microseconds.
    pub shown_us: u64,
    /// How long the display takes to refresh; zero when it varies.
    pub period_ns: u32,
    /// Shown from its own buffer, with nothing drawn on the GPU.
    pub zero_copy: bool,
    /// Replaced before it reached the display.
    pub discarded: bool,
}

/// How large the window is, for those not on its thread.
#[derive(Debug, Default)]
pub struct Extent(AtomicU64);

impl Extent {
    fn set(&self, width: i32, height: i32) {
        let packed = u64::from(width.cast_unsigned()) << 32 | u64::from(height.cast_unsigned());
        self.0.store(packed, Ordering::Relaxed);
    }

    pub fn get(&self) -> (i32, i32) {
        let packed = self.0.load(Ordering::Relaxed);
        (
            ((packed >> 32) as u32).cast_signed(),
            (packed as u32).cast_signed(),
        )
    }
}

pub struct Window {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    shm: WlShm,
    surface: WlSurface,
    viewport: WpViewport,
    presentation: WpPresentation,
    representation: Option<WpColorRepresentationSurfaceV1>,
    _feedback: Option<ZwpLinuxDmabufFeedbackV1>,
    workspace: Option<MeridianStreamWorkspaceV1>,
    _toplevel: XdgToplevel,
    _xdg_surface: XdgSurface,
    _seat: Option<WlSeat>,
    buffers: Vec<WlBuffer>,
}

#[derive(Default)]
struct State {
    configured: Option<(i32, i32)>,
    size: (i32, i32),
    extent: Arc<Extent>,
    closed: bool,
    buffer_generation: u64,
    released: Vec<usize>,
    pointer: Option<WlPointer>,
    frame_done: bool,
    presented: Vec<Presented>,
    main_device: Option<u64>,
    format_table: Vec<(u32, u64)>,
    formats: Vec<(u32, u64)>,
    outputs: Vec<(WlOutput, String)>,
    shown: Option<bool>,
    asked: Vec<Asked>,
}

const NV12: u32 = u32::from_le_bytes(*b"NV12");
/// A format and a modifier, with padding between.
const TABLE_ENTRY: usize = 16;

fn bound<I>(
    globals: &GlobalList,
    handle: &QueueHandle<State>,
    versions: std::ops::RangeInclusive<u32>,
    name: &'static str,
) -> Result<I, WindowError>
where
    I: wayland_client::Proxy + 'static,
    State: Dispatch<I, ()>,
{
    globals
        .bind(handle, versions, ())
        .map_err(|_| WindowError::Missing(name))
}

impl Window {
    /// Opens it fullscreen, its buffers turned by `turn`, and waits to be told
    /// its size. With `no_pointer`, the pointer is not drawn over it. Given the
    /// name of the machine it shows, it is shown on a workspace of its own
    /// where the compositor has those.
    ///
    /// # Errors
    /// When there is no compositor, or it lacks what this needs.
    pub fn open(
        turn: Transform,
        no_pointer: bool,
        on: Option<&str>,
        machine: Option<&str>,
    ) -> Result<Self, WindowError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| WindowError::Connect(error.to_string()))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| WindowError::Connect(error.to_string()))?;
        let handle = queue.handle();
        let compositor: WlCompositor = bound(&globals, &handle, 4..=6, "wl_compositor")?;
        let shell: XdgWmBase = bound(&globals, &handle, 1..=6, "xdg_wm_base")?;
        let shm: WlShm = bound(&globals, &handle, 1..=1, "wl_shm")?;
        let dmabuf: Option<ZwpLinuxDmabufV1> = globals.bind(&handle, 3..=5, ()).ok();
        let viewporter: WpViewporter = bound(&globals, &handle, 1..=1, "wp_viewporter")?;
        let presentation: WpPresentation = bound(&globals, &handle, 1..=1, "wp_presentation")?;
        let representation: Option<WpColorRepresentationManagerV1> =
            globals.bind(&handle, 1..=1, ()).ok();
        // The pointer has no place over a picture, and drawn over it would
        // keep the picture from being shown as it is.
        let seat: Option<WlSeat> = no_pointer
            .then(|| globals.bind(&handle, 1..=9, ()).ok())
            .flatten();
        let surface = compositor.create_surface(&handle, ());
        let viewport = viewporter.get_viewport(&surface, &handle, ());
        let said = representation.map(|manager| manager.get_surface(&surface, &handle, ()));
        surface.set_buffer_transform(turn);
        let feedback = dmabuf
            .as_ref()
            .filter(|dmabuf| dmabuf.version() >= 4)
            .map(|dmabuf| dmabuf.get_default_feedback(&handle, ()));
        let xdg_surface = shell.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg_surface.get_toplevel(&handle, ());
        toplevel.set_title("Stream".to_owned());
        toplevel.set_app_id("meridian-stream".to_owned());
        let workspace = machine.and_then(|name| {
            let workspaces: MeridianStreamWorkspacesV1 = globals.bind(&handle, 1..=1, ()).ok()?;
            Some(workspaces.get_stream_workspace(&toplevel, name.to_owned(), &handle, ()))
        });
        let mut state = State::default();
        let target = on.and_then(|on| {
            for global in globals.contents().clone_list() {
                if global.interface == "wl_output" {
                    let output: WlOutput =
                        globals
                            .registry()
                            .bind(global.name, global.version.min(4), &handle, ());
                    state.outputs.push((output, String::new()));
                }
            }
            queue.roundtrip(&mut state).ok()?;
            state
                .outputs
                .iter()
                .find(|(_, name)| name == on)
                .map(|(output, _)| output.clone())
        });
        toplevel.set_fullscreen(target.as_ref());
        surface.commit();
        while state.configured.is_none() {
            queue
                .blocking_dispatch(&mut state)
                .map_err(|_| WindowError::Lost)?;
            if state.closed {
                return Err(WindowError::Closed);
            }
        }
        queue.roundtrip(&mut state).map_err(|_| WindowError::Lost)?;
        Ok(Self {
            connection,
            queue,
            state,
            dmabuf,
            shm,
            surface,
            viewport,
            presentation,
            representation: said,
            _feedback: feedback,
            workspace,
            _toplevel: toplevel,
            _xdg_surface: xdg_surface,
            _seat: seat,
            buffers: Vec::new(),
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }

    pub fn extent(&self) -> Arc<Extent> {
        Arc::clone(&self.state.extent)
    }

    /// The GPU the compositor draws with, by its number.
    pub fn main_device(&self) -> Option<u64> {
        self.state.main_device
    }

    /// Whether the compositor takes buffers of this format and modifier.
    pub fn takes(&self, fourcc: u32, modifier: u64) -> bool {
        self.state.formats.contains(&(fourcc, modifier))
    }

    /// Takes the decoder's buffers in, to show by their index.
    pub fn take_buffers(&mut self, buffers: DecodeBuffers<'_>) {
        let handle = self.queue.handle();
        let generation = self.state.buffer_generation;
        match buffers {
            DecodeBuffers::Dmabuf(buffers) => {
                let Some(dmabuf) = &self.dmabuf else {
                    return;
                };
                if buffers.iter().any(|planes| planes.fourcc == NV12)
                    && let Some(representation) = &self.representation
                {
                    // Every stream is coded so; see `crate::encode`.
                    representation.set_coefficients_and_range(Coefficients::Bt601, Range::Limited);
                }
                for (index, planes) in buffers.iter().enumerate() {
                    let params = dmabuf.create_params(&handle, ());
                    let modifier = planes.modifier;
                    for (plane, (fd, offset, stride)) in (0..).zip(&planes.planes) {
                        params.add(
                            fd.as_fd(),
                            plane,
                            *offset,
                            *stride,
                            (modifier >> 32) as u32,
                            modifier as u32,
                        );
                    }
                    self.buffers.push(params.create_immed(
                        planes.width.cast_signed(),
                        planes.height.cast_signed(),
                        planes.fourcc,
                        Flags::empty(),
                        &handle,
                        (generation, index),
                    ));
                    params.destroy();
                }
            }
            DecodeBuffers::Shm(buffers) => {
                for (index, buf) in buffers.iter().enumerate() {
                    let size = buf.stride.saturating_mul(buf.height).cast_signed();
                    let pool = self.shm.create_pool(buf.fd.as_fd(), size, &handle, ());
                    let buffer = pool.create_buffer(
                        0,
                        buf.width.cast_signed(),
                        buf.height.cast_signed(),
                        buf.stride.cast_signed(),
                        ShmFormat::Xrgb8888,
                        &handle,
                        (generation, index),
                    );
                    pool.destroy();
                    self.buffers.push(buffer);
                }
            }
        }
    }

    pub fn has_buffers(&self) -> bool {
        !self.buffers.is_empty()
    }

    /// Lets go of the buffers, for a decoder of another size.
    pub fn forget_buffers(&mut self) {
        self.state.buffer_generation = self.state.buffer_generation.wrapping_add(1);
        for buffer in self.buffers.drain(..) {
            buffer.destroy();
        }
        self.state.released.clear();
    }

    /// Shows buffer `index` as picture `picture`, asking to hear when another
    /// can follow it.
    pub fn show(&mut self, index: usize, picture: u64) -> Result<(), WindowError> {
        let handle = self.queue.handle();
        let (width, height) = self.state.size;
        if width > 0 && height > 0 {
            self.viewport.set_destination(width, height);
        }
        self.surface.attach(self.buffers.get(index), 0, 0);
        self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.surface.frame(&handle, ());
        self.presentation.feedback(&self.surface, &handle, picture);
        self.surface.commit();
        self.state.frame_done = false;
        self.connection.flush().map_err(|_| WindowError::Lost)
    }

    /// Buffers the compositor let go of since the last call.
    pub fn take_released(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.state.released)
    }

    /// Whether the compositor is ready for the next picture, once.
    pub fn take_frame_done(&mut self) -> bool {
        std::mem::take(&mut self.state.frame_done)
    }

    pub fn take_presented(&mut self) -> Vec<Presented> {
        std::mem::take(&mut self.state.presented)
    }

    /// Whether its workspace became shown or stopped being so, since last
    /// asked.
    pub fn take_shown(&mut self) -> Option<bool> {
        self.state.shown.take()
    }

    /// What the user asked of its workspace since last taken.
    pub fn take_asked(&mut self) -> Vec<Asked> {
        std::mem::take(&mut self.state.asked)
    }

    /// Tells how well the stream arrives, from 0 to 3, beside its name.
    pub fn set_signal(&self, bars: u32) {
        if let Some(workspace) = &self.workspace {
            workspace.set_signal(bars);
        }
    }

    /// Has its picture darkened, saying `text`, with a button closing the
    /// stream and one connecting again.
    pub fn set_lost(&self, text: String, close: String, connect: String) {
        if let Some(workspace) = &self.workspace {
            workspace.set_lost(text, close, connect);
        }
    }

    /// Has its picture shown as it is again, once connected.
    pub fn set_connected(&self) {
        if let Some(workspace) = &self.workspace {
            workspace.set_connected();
        }
    }

    /// What the overview asks once its picture is thrown away: `text`, with
    /// a button keeping the stream and one ending it.
    pub fn set_end_question(&self, text: String, keep: String, end: String) {
        if let Some(workspace) = &self.workspace {
            workspace.set_end_question(text, keep, end);
        }
    }

    /// Shows its workspace.
    pub fn show_workspace(&self) {
        if let Some(workspace) = &self.workspace {
            workspace.show();
        }
    }

    /// Waits until the compositor tells something, one of `others` is ready
    /// for its flags, or `within` has passed.
    pub fn wait(
        &mut self,
        others: &[(BorrowedFd<'_>, PollFlags)],
        within: Option<Duration>,
    ) -> Result<(), WindowError> {
        self.connection.flush().map_err(|_| WindowError::Lost)?;
        let Some(guard) = self.queue.prepare_read() else {
            return self.dispatch();
        };
        // The thread following the hands reads this connection too, and may have
        // read what is for here since the last look. With the guard held it can
        // read no more, so nothing waits in the queue through the poll.
        let waiting = self
            .queue
            .dispatch_pending(&mut self.state)
            .map_err(|_| WindowError::Lost)?;
        if waiting > 0 {
            return self.dispatch();
        }
        let connection = guard.connection_fd();
        let mut fds = vec![PollFd::new(&connection, PollFlags::IN)];
        for (fd, flags) in others {
            fds.push(PollFd::new(fd, *flags));
        }
        let timeout = within.map(|within| Timespec {
            tv_sec: i64::try_from(within.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(within.subsec_nanos()),
        });
        loop {
            match poll(&mut fds, timeout.as_ref()) {
                Ok(_) => break,
                Err(Errno::INTR) => {}
                Err(_) => return Err(WindowError::Lost),
            }
        }
        if !fds[0].revents().is_empty() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(WindowError::Lost),
            }
        }
        self.dispatch()
    }

    fn dispatch(&mut self) -> Result<(), WindowError> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|_| WindowError::Lost)?;
        if self.state.closed {
            return Err(WindowError::Closed);
        }
        Ok(())
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        shell: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = Some(state.size);
        }
    }
}

impl Dispatch<XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                state.size = (width, height);
                state.extent.set(width, height);
            }
            xdg_toplevel::Event::Close => state.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(handle, ()));
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        _: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter { serial, .. } = event {
            pointer.set_cursor(serial, None, 0, 0);
        }
    }
}

impl Dispatch<WlBuffer, (u64, usize)> for State {
    fn event(
        state: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        &(generation, index): &(u64, usize),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event
            && generation == state.buffer_generation
        {
            state.released.push(index);
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_done = true;
        }
    }
}

impl Dispatch<WpPresentationFeedback, u64> for State {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        picture: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                flags,
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                ..
            } => {
                let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
                state.presented.push(Presented {
                    picture: *picture,
                    at: Instant::now(),
                    shown_us: seconds * 1_000_000 + u64::from(tv_nsec) / 1000,
                    // Told as the shortest it can be where it varies, the kind
                    // says so; a picture then goes on as it comes.
                    period_ns: if matches!(flags, WEnum::Value(flags) if flags.contains(Kind::Vsync)) {
                        refresh
                    } else {
                        0
                    },
                    zero_copy: matches!(flags, WEnum::Value(flags) if flags.contains(Kind::ZeroCopy)),
                    discarded: false,
                });
            }
            wp_presentation_feedback::Event::Discarded => state.presented.push(Presented {
                picture: *picture,
                at: Instant::now(),
                shown_us: 0,
                period_ns: 0,
                zero_copy: false,
                discarded: true,
            }),
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                state.main_device = device.try_into().ok().map(u64::from_ne_bytes);
            }
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, size } => {
                let mut table = vec![0; size as usize];
                if File::from(fd).read_exact_at(&mut table, 0).is_err() {
                    tracing::warn!("cannot read the compositor's table of formats");
                    return;
                }
                state.format_table = table
                    .as_chunks::<TABLE_ENTRY>()
                    .0
                    .iter()
                    .filter_map(|entry| {
                        Some((
                            u32::from_ne_bytes(entry[..4].try_into().ok()?),
                            u64::from_ne_bytes(entry[8..].try_into().ok()?),
                        ))
                    })
                    .collect();
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFormats { indices } => {
                let found = indices
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter_map(|&index| {
                        let index = u16::from_ne_bytes(index);
                        state.format_table.get(usize::from(index)).copied()
                    })
                    .collect::<Vec<_>>();
                state.formats.extend(found);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        _: zwp_linux_buffer_params_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(State, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, (0u64, 0usize)),
    ]);
}

impl Dispatch<WpColorRepresentationManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &WpColorRepresentationManagerV1,
        _: wp_color_representation_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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

impl Dispatch<MeridianStreamWorkspaceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &MeridianStreamWorkspaceV1,
        event: meridian_stream_workspace_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            meridian_stream_workspace_v1::Event::Shown { shown } => state.shown = Some(shown != 0),
            meridian_stream_workspace_v1::Event::Disconnect => state.asked.push(Asked::Disconnect),
            meridian_stream_workspace_v1::Event::Connect => state.asked.push(Asked::Connect),
            meridian_stream_workspace_v1::Event::End => state.asked.push(Asked::End),
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier {
            format,
            modifier_hi,
            modifier_lo,
        } = event
        {
            let modifier = u64::from(modifier_hi) << 32 | u64::from(modifier_lo);
            state.formats.push((format, modifier));
        }
    }
}

delegate_noop!(State: ignore MeridianStreamWorkspacesV1);
delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: ignore WpPresentation);
delegate_noop!(State: ignore WpColorRepresentationSurfaceV1);
