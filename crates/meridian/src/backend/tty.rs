//! The displays and input devices of a seat, taken over from a virtual
//! terminal through the session's seat manager: displays driven through
//! Meridian's own atomic mode setting, input through libinput.

mod color;
mod committer;
mod console;
mod flips;
mod hotplug;
mod input;
mod lease;
mod motor;
mod overlay;
mod pacing;
mod picture;
mod refresh;
mod render;
mod schedule;
mod screen;
mod seat;
mod session;
#[cfg(test)]
mod tests;
mod virtual_display;
mod yuv;

use std::{
    os::fd::{AsFd, OwnedFd},
    time::{Duration, Instant},
};

use ::input::{self as libinput, Libinput};
use anyhow::{Context, anyhow};
use calloop::{
    Interest, LoopHandle, Mode as Trigger, PostAction,
    channel::{self, Sender},
    generic::Generic,
};
use meridian_kms::{
    self as kms,
    drm::node::{DrmNode, NodeType},
};
use tracing::{info, warn};
use wayland_server::DisplayHandle;

use self::{
    committer::Failed,
    console::Console,
    hotplug::gpu_path,
    lease::Leases,
    pacing::Wake,
    screen::Screen,
    seat::{open_motor, watch_seat},
    session::Session,
    virtual_display::VirtualDisplay,
};
use super::{
    flip_log::FlipLog,
    gpu::{Capture, Gpu, captured_on},
    memory::MemoryScreen,
    signal,
};
use crate::{
    dmabuf::Feedback,
    geometry::{Physical, Size, Transform},
    night_light,
    outputs::{Mode, Output, PhysicalProperties, Subpixel},
    presentation::Presented,
    protocols::frames::meridian_output_frames_v1::MeridianOutputFramesV1,
    render::target::Target,
    state::{Shell, State},
};

const SDR_WHITE: f64 = 203.0;

const XR30: u32 = u32::from_le_bytes(*b"XR30");
const XB30: u32 = u32::from_le_bytes(*b"XB30");
const XR24: u32 = u32::from_le_bytes(*b"XR24");
const XB24: u32 = u32::from_le_bytes(*b"XB24");
/// What displays are scanned out in, preferred first: ten bits a channel
/// where the GPU and display take them, else eight. Opaque formats, as a
/// primary plane shows no alpha.
const TEN_BIT_FORMATS: [u32; 4] = [XR30, XB30, XR24, XB24];
const EIGHT_BIT_FORMATS: [u32; 2] = [XR24, XB24];

const LEAVING: Duration = Duration::from_secs(1);
/// How long Meridian waits as it ends for a frame on its way to a display.
const LAST_FLIP: Duration = Duration::from_millis(100);
/// What a virtual display is made at when nothing else is asked for.
const VIRTUAL_SIZE: (i32, i32) = (1920, 1080);
const VIRTUAL_REFRESH_MILLIHERTZ: i32 = 60_000;

pub struct Tty {
    pub gpu: Gpu,
    sampled: Option<Feedback>,
    session: Session,
    libinput: Libinput,
    /// The vibration motor, while the session has the seat.
    pub motor: Option<motor::Motor>,
    device: kms::Device,
    card: libc::dev_t,
    render_node: DrmNode,
    handle: LoopHandle<'static, State>,
    screens: Vec<Screen>,
    virtuals: Vec<VirtualDisplay>,
    virtuals_made: u32,
    devices: Vec<libinput::Device>,
    away_devices: Vec<libinput::Device>,
    console: Console,
    warmth: f64,
    sdr_white: f64,
    held: Option<Instant>,
    log: Option<FlipLog>,
    wake: Wake,
    waits_on_clients: bool,
    last_ticket: Option<u64>,
    leases: Leases,
    failed: Sender<Failed>,
    /// Whether the system power profile is `power-saver` (caps refresh <= 60 Hz seamlessly).
    power_saver: bool,
    idle_refresh_armed: bool,
}

impl Tty {
    /// Drops every GPU texture, fence, and cached backdrop held across TTY displays.
    pub fn drop_gpu_caches(&mut self) {
        for screen in &mut self.screens {
            screen.drop_gpu_caches();
        }
        for display in &mut self.virtuals {
            display.drop_gpu_caches();
        }
        self.gpu.drop_caches();
        self.last_ticket = None;
        self.wake = Wake::default();
    }

    /// Recreates the Vulkan renderer and rebinds all physical and virtual displays.
    pub fn recover_gpu(&mut self, software_only: bool) -> anyhow::Result<()> {
        self.drop_gpu_caches();
        let node = (!software_only).then_some(self.render_node);
        let mut gpu = Gpu::vulkan(node)?;
        if self.logs_pacing() {
            gpu.renderer.time_passes(true);
        }
        self.sampled = gpu.dmabuf_feedback();
        self.gpu = gpu;
        let active = self.session.is_active();
        if active && let Some(node) = self.gpu.node() {
            console::draw_first(&self.device, node.dev_id());
        }
        for screen in &mut self.screens {
            let fourccs = fourccs_for(screen.ten_bit == Some(true));
            screen.rebind_gpu(&self.device, &mut self.gpu, fourccs, active)?;
            screen.scanout = self
                .gpu
                .scanout_feedback(self.card, &screen.plane_formats());
            if self.gpu.node().is_none() {
                screen.ten_bit = None;
                screen.hdr = None;
                screen.target = Target::SDR;
            }
        }
        for display in &mut self.virtuals {
            display.screen.rebind_gpu(&mut self.gpu)?;
        }
        Ok(())
    }

    /// What each display keeps of the glass on it.
    pub fn panes(&self) -> impl Iterator<Item = &crate::render::glass::Panes> {
        self.screens
            .iter()
            .map(|screen| &screen.panes)
            .chain(self.virtuals.iter().map(|display| &display.screen.panes))
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut crate::render::glass::Panes> {
        self.screens
            .iter_mut()
            .map(|screen| &mut screen.panes)
            .chain(
                self.virtuals
                    .iter_mut()
                    .map(|display| &mut display.screen.panes),
            )
    }

    /// Takes the seat, drives the displays of the GPU they hang off and
    /// draws with it, and reads the seat's input devices, their events
    /// handled on `handle`.
    pub fn new(
        handle: &LoopHandle<'static, State>,
        display: &DisplayHandle,
        log: Option<FlipLog>,
    ) -> anyhow::Result<Self> {
        let (session, woken) = Session::open().context("taking the seat")?;
        let seat = session.seat().to_owned();
        let path = gpu_path(&seat)?;
        let node =
            DrmNode::from_path(&path).with_context(|| format!("{} is no GPU", path.display()))?;
        info!(gpu = %path.display(), seat, "taking over the displays");

        let fd = session
            .open_device(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        let card = rustix::fs::fstat(&fd)
            .with_context(|| format!("reading {}", path.display()))?
            .st_rdev;
        let device = kms::Device::new(fd).context("driving the displays")?;
        // Started away from the terminal in front, as a login screen starts
        // a session, what is shown is another session's, not the console's.
        let console = match device.objects() {
            Ok(objects) if session.is_active() => Console::of(&objects),
            Ok(_) => Console::default(),
            Err(error) => {
                warn!("the console's displays are not kept: {error}");
                Console::default()
            }
        };
        let render_node = node
            .node_with_type(NodeType::Render)
            .and_then(Result::ok)
            .unwrap_or(node);
        let gpu = Gpu::vulkan(Some(render_node))?;
        if session.is_active()
            && let Some(node) = gpu.node()
        {
            console::draw_first(&device, node.dev_id());
        }

        let mut libinput = Libinput::new_with_udev(session.clone());
        libinput
            .udev_assign_seat(&seat)
            .map_err(|()| anyhow!("reading the input devices of {seat}"))?;
        // A context made while the session is away has none of the devices, and
        // a resume only takes them up after a suspend.
        if !session.is_active() {
            libinput.suspend();
        }
        // As strong as the settings say once they are read.
        let motor = session
            .is_active()
            .then(|| open_motor(&session, 1.0))
            .flatten();

        let flips = device
            .card()
            .as_fd()
            .try_clone_to_owned()
            .context("watching the displays")?;
        insert(
            handle,
            Generic::new(flips, Interest::READ, Trigger::Level),
            |_, _, state| {
                state.tty_flips();
                Ok(PostAction::Continue)
            },
        )?;
        let (failed, failures) = channel::channel();
        insert(handle, failures, |event, (), state| {
            if let channel::Event::Msg(failed) = event {
                state.tty_failed(&failed);
            }
        })?;
        let (power_tx, power_rx) = channel::channel();
        crate::cpu::watch_power_saver(move |saving| power_tx.send(saving).is_ok());
        insert(handle, power_rx, |event, (), state| {
            if let channel::Event::Msg(saving) = event {
                state.tty_power_saver(saving);
            }
        })?;
        watch_seat(handle, &session, woken, &libinput, node.dev_id())?;

        Ok(Self {
            sampled: gpu.dmabuf_feedback(),
            gpu,
            session,
            libinput,
            motor,
            device,
            card,
            render_node,
            handle: handle.clone(),
            screens: Vec::new(),
            virtuals: Vec::new(),
            virtuals_made: 0,
            devices: Vec::new(),
            away_devices: Vec::new(),
            console,
            warmth: f64::from(night_light::NEUTRAL),
            sdr_white: SDR_WHITE,
            held: None,
            log,
            wake: Wake::default(),
            waits_on_clients: false,
            last_ticket: None,
            leases: Leases::new(display, &path),
            failed,
            power_saver: false,
            idle_refresh_armed: false,
        })
    }

    fn wake(&self) {
        self.handle.insert_idle(State::queue_frame);
    }

    fn screen(&self, output: &Output) -> Option<&Screen> {
        self.screens.iter().find(|screen| screen.output == *output)
    }

    fn screen_mut(&mut self, output: &Output) -> Option<&mut Screen> {
        self.screens
            .iter_mut()
            .find(|screen| screen.output == *output)
    }

    fn virtual_display(&self, output: &Output) -> Option<&VirtualDisplay> {
        self.virtuals
            .iter()
            .find(|display| display.output() == output)
    }

    fn virtual_display_mut(&mut self, output: &Output) -> Option<&mut VirtualDisplay> {
        self.virtuals
            .iter_mut()
            .find(|display| display.output() == output)
    }

    /// Makes a display that is only memory, ticking on a clock of its own.
    pub fn add_output(
        &mut self,
        size: Option<Size<i32, Physical>>,
        refresh: Option<i32>,
        name: Option<&str>,
    ) -> anyhow::Result<Output> {
        self.virtuals_made += 1;
        let output = Output::new(
            name.map_or_else(|| format!("VIRTUAL-{}", self.virtuals_made), str::to_owned),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Meridian".to_owned(),
                model: "Virtual display".to_owned(),
                serial_number: String::new(),
            },
        );
        let size = size.unwrap_or_else(|| VIRTUAL_SIZE.into());
        let mode = Mode {
            size,
            refresh: refresh.unwrap_or(VIRTUAL_REFRESH_MILLIHERTZ),
        };
        output.add_mode(mode);
        output.set_preferred(mode);
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        let screen = MemoryScreen::new(&mut self.gpu, output.clone(), size)?;
        self.virtuals
            .push(VirtualDisplay::new(screen, Instant::now()));
        Ok(output)
    }

    /// Takes a virtual display away; real ones are only ever unplugged.
    pub fn remove_output(&mut self, output: &Output) -> anyhow::Result<()> {
        let Some(index) = self
            .virtuals
            .iter()
            .position(|display| display.output() == output)
        else {
            return Err(anyhow!("{} has to be unplugged", output.name()));
        };
        let mut display = self.virtuals.remove(index);
        display.screen.fail_captures("the output is gone");
        display.screen.stop_frames();
        Ok(())
    }

    pub fn give_frames(&mut self, output: &Output, taker: &MeridianOutputFramesV1) -> bool {
        let Self { gpu, virtuals, .. } = self;
        virtuals
            .iter_mut()
            .find(|display| display.output() == output)
            .is_some_and(|display| {
                display
                    .screen
                    .give_frames(gpu, taker.clone())
                    .inspect_err(|error| warn!("{} gives no frames: {error:#}", output.name()))
                    .unwrap_or(false)
            })
    }

    pub fn frame_released(&mut self, output: &Output, serial: u32) -> bool {
        self.virtual_display_mut(output)
            .is_some_and(|display| display.screen.frame_released(serial))
    }

    pub fn steer_frames(&mut self, output: &Output, period_ns: u32, shift_ns: i32) {
        if let Some(display) = self.virtual_display_mut(output) {
            display.steer(period_ns, shift_ns);
        }
    }

    pub fn take_frames_back(&mut self, output: &Output, taker: &MeridianOutputFramesV1) -> bool {
        let Self { gpu, virtuals, .. } = self;
        virtuals
            .iter_mut()
            .find(|display| display.output() == output)
            .is_some_and(|display| {
                display
                    .screen
                    .take_frames_back(gpu, taker)
                    .inspect_err(|error| warn!("{} has no images left: {error:#}", output.name()))
                    .unwrap_or(false)
            })
    }

    pub fn showing(&self) -> bool {
        self.session.is_active()
    }

    /// Has every screen drawn again in full.
    pub fn forget_contents(&mut self) {
        for screen in &mut self.screens {
            screen.forget_contents();
        }
    }

    /// Writes an event of a `kind` into the pacing log, while it is kept.
    pub fn log_event(&mut self, kind: &str, what: std::fmt::Arguments<'_>) {
        if let Some(log) = &mut self.log
            && let Err(error) = log.event(kind, what)
        {
            warn!("the pacing log stops: {error}");
            self.log = None;
        }
    }

    pub fn logs_pacing(&self) -> bool {
        self.log.is_some()
    }

    /// What the GPU itself took over the run with timeline `ticket`.
    pub fn gpu_took(&mut self, ticket: u64, took: Duration) {
        self.wake.gpu_took(ticket, took);
    }

    /// The GPU timeline ticket of the display frame last rendered, if any.
    pub fn take_ticket(&mut self) -> Option<u64> {
        self.last_ticket.take()
    }

    /// The frame about to be drawn waits on the GPU for clients' buffers
    /// taken before they were drawn.
    pub fn waits_on_clients(&mut self) {
        self.waits_on_clients = true;
    }

    /// An update was applied, to be drawn for a refresh a frame that
    /// changed nothing was drawn for.
    pub fn update_let_through(&mut self) {
        for screen in &mut self.screens {
            screen.drawn_for.let_through();
        }
        for display in &mut self.virtuals {
            display.drawn_for.let_through();
        }
    }

    /// When a display holding what changed for a game's next frame shows it
    /// anyway, if one does.
    pub fn take_held(&mut self) -> Option<Instant> {
        self.held.take()
    }

    /// The buffers a window covering an output is best handed over in, and
    /// those for every other surface.
    pub fn dmabuf_feedback(&self, output: &Output) -> Option<(&Feedback, &Feedback)> {
        let screen = self.screen(output)?;
        Some((screen.scanout.as_ref()?, self.sampled.as_ref()?))
    }

    /// The card, for clients' timelines of explicit sync to be imported on.
    pub fn syncobj_device(&self) -> Option<OwnedFd> {
        self.device.card().as_fd().try_clone_to_owned().ok()
    }

    /// Whether the cursor on `output` currently rides a hardware plane.
    pub fn cursor_on_plane(&self, output: &Output) -> bool {
        self.screen(output).is_some_and(Screen::cursor_shown)
    }

    /// Whether a frame waits for an output's display to show it.
    pub fn awaits_frame_on(&self, output: &Output) -> bool {
        self.screen(output).is_some_and(|screen| screen.queued)
            || self
                .virtual_display(output)
                .is_some_and(VirtualDisplay::is_queued)
    }

    /// Keeps what clients asked to hear of the frame queued on an output,
    /// to tell them once the display shows it; gives it back when none is.
    pub fn hold_feedback(&mut self, output: &Output, feedback: Presented) -> Option<Presented> {
        if let Some(display) = self.virtual_display_mut(output) {
            return display.hold_feedback(feedback);
        }
        match self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output && screen.queued)
        {
            Some(screen) => {
                match &mut screen.ahead {
                    Some(ahead) => ahead.feedback = Some(feedback),
                    None => screen.feedback = Some(feedback),
                }
                None
            }
            None => Some(feedback),
        }
    }

    /// Hands a picture the display's last frame if that shows what it asks
    /// for, else keeps it for the next frame: whether that has to be drawn
    /// for it.
    pub fn capture(&mut self, output: &Output, capture: Capture, shell: &Shell) -> bool {
        if let Some(display) = self
            .virtuals
            .iter_mut()
            .find(|display| display.screen.output == *output)
        {
            return display.screen.capture(&mut self.gpu, capture, shell);
        }
        let blacked = shell.blacks_out(output);
        let Some(screen) = self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
        else {
            capture.fail("the output is gone");
            return false;
        };
        let mut captures = vec![capture];
        self.gpu
            .hand_out_drawn(&mut captures, &screen.frames, &screen.target, blacked);
        let left = !captures.is_empty();
        screen.captures.append(&mut captures);
        left
    }

    /// Takes in which displays pictures are taken of frame after frame,
    /// and whether with the cursor.
    pub fn captured(&mut self, captured: &[(Output, bool)]) {
        for screen in &mut self.screens {
            screen.captured = captured_on(captured, &screen.output);
        }
        for display in &mut self.virtuals {
            display.screen.captured(captured);
        }
    }

    fn await_flips(&mut self, longest: Duration) {
        let until = Instant::now() + longest;
        while self.screens.iter().any(|screen| screen.queued) {
            let Some(left) = until.checked_duration_since(Instant::now()) else {
                return;
            };
            let card = self.device.card();
            if !meridian_vulkan::wait_for(card.as_fd(), Some(left)).unwrap_or(false) {
                return;
            }
            for flip in self.device.flips().unwrap_or_default() {
                if let Some(screen) = self
                    .screens
                    .iter_mut()
                    .find(|screen| screen.crtc.handle == flip.crtc)
                {
                    screen.shown();
                }
            }
        }
    }

    fn let_go(&mut self, console: bool) {
        for screen in &mut self.screens {
            screen.wanted.lut = screen
                .hdr
                .as_ref()
                .filter(|hdr| hdr.on && !console)
                .and_then(|hdr| signal::pq_lut(&screen.crtc, hdr.levels(), [1.0; 3]));
            if let Err(error) = screen.commit_signal(&self.device) {
                warn!("{} is left as it was: {error}", screen.output.name());
            }
        }
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        let active = self.session.is_active();
        let console = !self.console.is_empty();
        if active {
            self.await_flips(LAST_FLIP);
            self.let_go(console);
        }
        for screen in &self.screens {
            screen.wait_for_commits();
        }
        let handed = active && console && self.console.hand_back(&self.device);
        if !handed {
            // Away, the frames shown may still be ours, whoever has the
            // displays not having shown one of theirs yet.
            for screen in &mut self.screens {
                screen.leave_shown();
            }
        }
    }
}

fn fourccs_for(ten_bit: bool) -> &'static [u32] {
    if ten_bit {
        &TEN_BIT_FORMATS
    } else {
        &EIGHT_BIT_FORMATS
    }
}

fn insert<S, F>(handle: &LoopHandle<'static, State>, source: S, callback: F) -> anyhow::Result<()>
where
    S: calloop::EventSource + 'static,
    F: FnMut(S::Event, &mut S::Metadata, &mut State) -> S::Ret + 'static,
{
    handle
        .insert_source(source, callback)
        .map_err(|error| anyhow!("watching the seat: {}", error.error))?;
    Ok(())
}
