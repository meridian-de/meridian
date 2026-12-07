//! The displays and input devices of a seat, taken over from a virtual
//! terminal through the session's seat manager: displays driven through
//! Meridian's own atomic mode setting, input through libinput.

mod committer;
mod console;
mod input;
mod lease;
mod motor;
mod overlay;
mod pacing;
mod picture;
mod refresh;
mod screen;
mod session;
mod virtual_display;
mod yuv;

use std::{
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use ::input::{
    self as libinput, DeviceCapability, Libinput,
    event::{DeviceEvent, EventTrait},
};
use anyhow::{Context, anyhow};
use calloop::{
    EventLoop, Interest, LoopHandle, Mode as Trigger, PostAction,
    channel::{self, Sender},
    generic::Generic,
    ping::PingSource,
    timer::{TimeoutAction, Timer},
};
use libdisplay_info::info::Info;
use meridian_kms::drm::node::{DrmNode, NodeType};
use meridian_kms::{
    self as kms, Connector, Crtc, Flip as KmsFlip, Objects, Plane,
    drm::control::{ModeTypeFlags, PlaneType, connector, crtc, plane},
};
use tracing::{info, warn};
use wayland_server::DisplayHandle;

use self::{
    committer::{Committer, Failed},
    console::Console,
    lease::{Leases, Lendable},
    overlay::{AssignedZpos, Overlay, Zpos, choose_zpos},
    pacing::{
        LastFlip, Lead, Wake, after_a_rest, ahead_lead, callback_time, deadline, direct_lead,
        drawn_for, hitch, lead, left_for_later, rested_lead, sequence_at, shown_at,
        uses_direct_lead,
    },
    picture::{Picture, drew},
    screen::{Drawing, Screen, ScreenHdr},
    session::{Change, Session},
    virtual_display::{Queued, VirtualDisplay},
};
use super::{
    Asked, Backend, Pointing,
    flip_log::{Flip, FlipLog},
    gpu::{Capture, Gpu, captured_on},
    memory::MemoryScreen,
    signal,
};
use crate::{
    clock,
    dmabuf::Feedback,
    geometry::{Physical, Size, Transform},
    night_light,
    outputs::{Mode, Output, PhysicalProperties, Subpixel, gamma::Ramps},
    performance::Draws,
    presentation::{Presented, Refresh},
    protocols::{
        frames::meridian_output_frames_v1::MeridianOutputFramesV1,
        presentation_time::wp_presentation_feedback::Kind,
    },
    render::target::Target,
    seat::keyboard::LedState,
    settings::Input,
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

struct RenderPass {
    active: bool,
    animating: bool,
    logging: bool,
    now: Instant,
    asked: Asked,
    pointing: Pointing,
    unfinished: bool,
    draws: Draws,
    wait: Duration,
}

#[derive(Default)]
struct ScreenOutcome {
    handed: bool,
    moved_on_planes: Option<Duration>,
}

fn turn_off_screen(screen: &mut Screen, device: &kms::Device, active: bool) {
    for capture in screen.captures.drain(..) {
        capture.fail("the output is turned off");
    }
    if active && !screen.dark {
        screen.dark = true;
        if let Err(error) = screen.turn_off(device) {
            warn!("{} did not turn off: {error}", screen.output.name());
        }
    }
}

fn handle_lost_frame(screen: &mut Screen, log: &mut Option<FlipLog>, now: Instant) {
    // A frame the display never showed is let go of, for the next to
    // take its place; the kernel refuses it while that one is still on its way.
    let Some(pending) = screen.lost(now) else {
        return;
    };
    let unsignalled = pending.unsignalled();
    warn!(
        "{} never showed the frame queued {:?} ago ({}), waiting on {unsignalled:?}",
        screen.output.name(),
        now.saturating_duration_since(pending.at),
        pending.what,
    );
    if let Some(flip_log) = log
        && let Err(error) = flip_log.event(
            "lost",
            format_args!(
                "output={} {} unsignalled={unsignalled:?}",
                screen.output.name(),
                pending.what
            ),
        )
    {
        warn!("the pacing log stops: {error}");
        *log = None;
    }
    screen.forget_queued();
}

fn log_screen_hold(
    log: &mut Option<FlipLog>,
    output: &str,
    now: Instant,
    reason: &'static str,
    due: Instant,
    committed: Option<Instant>,
    changes: &str,
) {
    if let Some(flip_log) = log
        && let Err(error) = flip_log.hold(output, now, reason, due, committed, changes)
    {
        warn!("the pacing log stops: {error}");
        *log = None;
    }
}

struct PaintedFrame {
    painted: crate::render::Painted,
    clear: [f32; 4],
    period: Duration,
    ahead: bool,
    lead: Duration,
    at: Instant,
    started: Instant,
    listed: Instant,
}

#[derive(Clone, Copy)]
struct QueuePlan {
    clear: [f32; 4],
    at: Instant,
    logging: bool,
    has_ahead: bool,
    free: bool,
    unchanged: bool,
}

struct QueuedFrame {
    direct: bool,
    placed: Option<Instant>,
}

fn select_frame_elements(
    painted: &mut crate::render::Painted,
    on_plane: bool,
    keep_painted: bool,
) -> Vec<crate::render::OutputElement> {
    if on_plane {
        painted.without_cursor()
    } else if keep_painted {
        painted.elements.clone()
    } else {
        painted.take_elements()
    }
}

fn queue_screen_frame(
    screen: &mut Screen,
    device: &kms::Device,
    gpu: &mut Gpu,
    shell: &Shell,
    painted: &mut crate::render::Painted,
    plan: QueuePlan,
) -> Option<QueuedFrame> {
    if plan.unchanged {
        return None;
    }
    let mut placed = None;
    if plan.has_ahead {
        let on_plane = screen.place_cursor(device, gpu, painted);
        let cursor = (!painted.cursor.is_empty()).then_some(!on_plane);
        let keep_painted = !screen.captures.is_empty() || plan.free;
        let elements = select_frame_elements(painted, on_plane, keep_painted);
        if screen.covering(device, &elements).is_none() {
            placed = Some(Instant::now());
            let drawing = Drawing {
                at: plan.at,
                cursor,
            };
            if screen.queue_ahead(gpu, elements, plan.clear, plan.logging, drawing) {
                return Some(QueuedFrame {
                    direct: false,
                    placed,
                });
            }
        }
    }
    if !plan.free {
        return None;
    }
    let on_plane = screen.place_cursor(device, gpu, painted);
    let cursor = (!painted.cursor.is_empty()).then_some(!on_plane);
    let elements = select_frame_elements(painted, on_plane, !screen.captures.is_empty());
    // A window covering the display is shown as it is where the
    // card takes its buffer, and drawn where it does not.
    let shown = match screen.covering(device, &elements) {
        Some(element) => {
            let tearing = shell.tearing(&screen.output);
            screen.submitted = None;
            screen.ticket = None;
            screen.queue_direct(device, element, tearing)
        }
        None => None,
    };
    let direct = shown.is_some();
    if shown == Some(true) {
        screen.frames.shown(None);
    }
    let queued = shown.unwrap_or_else(|| {
        let mut elements = elements;
        // Pictures taken of the display are handed its frames,
        // which then have to hold all it shows.
        screen.assign_overlays(
            device,
            &mut elements,
            !shell.desktop.overlay_planes_off && screen.captured.is_none(),
        );
        placed = Some(Instant::now());
        let drawing = Drawing {
            at: plan.at,
            cursor,
        };
        screen.queue(gpu, device, elements, plan.clear, plan.logging, drawing)
    });
    queued.then_some(QueuedFrame { direct, placed })
}

struct FlipInputs<'a> {
    ctx: &'a RenderPass,
    started: Instant,
    listed: Instant,
    at: Instant,
    following: bool,
    lead: Duration,
    queued: QueuedFrame,
    drew: Option<String>,
    committed: Option<Instant>,
    picture: &'a Picture,
}

fn build_screen_flip(screen: &mut Screen, inputs: FlipInputs<'_>) -> Flip {
    Flip {
        frame: inputs.ctx.now,
        started: inputs.started,
        listed: inputs.listed,
        placed: inputs.queued.placed,
        submitted: screen.submitted,
        ticket: screen.ticket,
        fenced: None,
        ended: Instant::now(),
        aimed: (!inputs.following).then_some(inputs.at),
        asked: screen.asked,
        due: inputs.ctx.asked.due,
        lead: Some(inputs.lead),
        wait: Some(inputs.ctx.wait),
        hitch: None,
        moved: None,
        held: screen.hold.take(),
        direct: inputs.queued.direct,
        torn: inputs.queued.direct && screen.torn,
        unfinished: inputs.ctx.unfinished,
        areas: screen.areas.take(),
        largest: screen.largest.take(),
        drew: inputs.drew,
        committed: inputs.committed,
        changes: inputs
            .ctx
            .logging
            .then(|| inputs.picture.changes(&screen.picture)),
    }
}

fn target_show_time(
    screen: &Screen,
    ahead: Option<Lead>,
    draws: Draws,
    wake: &Wake,
    now: Instant,
    period: Duration,
    cursor_only: bool,
) -> (Lead, Instant) {
    let following = screen.following();
    let lead = ahead.unwrap_or_else(|| lead_of(screen, draws, wake, now, period, cursor_only));
    // Drawn as it will be when shown, so motion keeps an even pace
    // however late after a refresh drawing starts.
    let at = match ahead {
        Some(_) => {
            let at = shown_at(now, screen.refreshed, period, following);
            at.max(screen.flip.aimed.unwrap_or(at)) + period
        }
        None => drawn_for(now, screen.refreshed, period, lead, following),
    };
    (lead, at)
}

fn record_screen_flip(
    screen: &mut Screen,
    flip: Flip,
    game: Option<(crate::window::WindowId, u64)>,
    has_ahead: bool,
    now: Instant,
    picture: Picture,
) {
    match &mut screen.ahead {
        Some(follows) if has_ahead => {
            follows.flip = flip;
            follows.game = game;
        }
        _ => {
            screen.flip = flip;
            screen.note_game(game, now);
        }
    }
    screen.picture = picture;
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

    fn came_back(&mut self, device: &libinput::Device) -> bool {
        let held = &mut self.away_devices;
        let same = |gone: &libinput::Device| {
            gone.sysname() == device.sysname()
                && gone.name() == device.name()
                && gone.id_vendor() == device.id_vendor()
                && gone.id_product() == device.id_product()
        };
        let Some(at) = held.iter().position(same) else {
            return false;
        };
        held.swap_remove(at);
        true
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

    /// Shows every display at a warmth, through its LUT, but those an app
    /// set the ramps of.
    pub fn set_warmth(&mut self, kelvin: f64) {
        self.warmth = kelvin;
        for screen in &mut self.screens {
            shade(screen, kelvin);
        }
        self.wake();
    }

    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        let screen = self.screen(output)?;
        let size = screen.crtc.gamma_length;
        (size > 0 && screen.crtc.props.get("GAMMA_LUT").is_some()).then_some(size as usize)
    }

    /// Shows a display through an app's gamma ramps, or with none at the
    /// night light's warmth again. Refused in HDR, whose LUT makes the
    /// signal.
    pub fn set_gamma(&mut self, output: &Output, ramps: Option<Ramps>) -> bool {
        let warmth = self.warmth;
        let Some(screen) = self.screen_mut(output) else {
            return false;
        };
        if ramps.is_some() && screen.hdr_on() {
            return false;
        }
        screen.gamma = ramps;
        let shaded = shade(screen, warmth);
        self.wake();
        shaded
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(error) = self.session.change_vt(vt) {
            warn!("cannot switch to virtual terminal {vt}: {error}");
        }
    }

    pub fn configure_devices(&mut self, input: &Input) {
        for device in &mut self.devices {
            input::configure(device, input);
        }
    }

    pub fn update_leds(&mut self, leds: LedState) {
        for device in &mut self.devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(lit(leds));
            }
        }
    }

    /// Shows a mode the display lists, in buffers of its size.
    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        if let Some(display) = self
            .virtuals
            .iter_mut()
            .find(|display| display.output() == output)
        {
            return display.screen.resize(&mut self.gpu, mode.size);
        }
        let ask = self.session.is_active();
        let index = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let screen = &mut self.screens[index];
        let listed = screen
            .modes
            .iter()
            .copied()
            .find(|&listed| Mode::from(listed) == mode)
            .ok_or_else(|| anyhow!("{} does not list that mode", output.name()))?;
        let before = screen.wanted.mode;
        screen.wanted.mode = Some(listed);
        screen.refresh_policy.set_configured(listed);
        let fourccs = fourccs_for(screen.ten_bit == Some(true));
        if let Err(error) = screen.make_swapchain(&self.device, &mut self.gpu, fourccs, ask) {
            screen.wanted.mode = before;
            if let Some(previous) = before {
                screen.refresh_policy.set_configured(previous);
            }
            return Err(error);
        }
        Ok(())
    }

    /// Whether an output's connector and CRTC let its refresh rate follow
    /// what is drawn.
    pub fn has_variable_refresh_rate(&self, output: &Output) -> bool {
        self.screen(output).is_some_and(|screen| {
            screen.connector.vrr_capable() && screen.crtc.props.get("VRR_ENABLED").is_some()
        })
    }

    /// Lets an output's refresh rate follow what is drawn from its next
    /// frame on, or not. False when it cannot.
    pub fn use_variable_refresh_rate(&mut self, output: &Output, on: bool) -> bool {
        if on && !self.has_variable_refresh_rate(output) {
            return false;
        }
        let Some(screen) = self.screen_mut(output) else {
            return false;
        };
        screen.wanted.vrr = on;
        true
    }

    /// Whether an output shows 10 bits a color channel; none where it
    /// cannot.
    pub fn ten_bit(&self, output: &Output) -> Option<bool> {
        self.screen(output)?.ten_bit
    }

    /// Shows 10 bits a color channel on an output, or 8, the link to its
    /// display held to 8 as well.
    pub fn set_ten_bit(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        if !self.session.is_active() {
            return Err(anyhow!("the displays are with another session"));
        }
        let index = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let screen = &mut self.screens[index];
        if screen.ten_bit.is_none() {
            return Err(anyhow!("{} cannot show 10 bits a channel", output.name()));
        }
        if !on && screen.hdr_on() {
            return Err(anyhow!("{} shows HDR, which needs 10 bits", output.name()));
        }
        let wanted: &[u32] = if on {
            &TEN_BIT_FORMATS[..2]
        } else {
            &EIGHT_BIT_FORMATS
        };
        if !screen
            .fourcc()
            .is_some_and(|fourcc| wanted.contains(&fourcc))
        {
            screen
                .make_swapchain(&self.device, &mut self.gpu, wanted, true)
                .map_err(|_| {
                    anyhow!(
                        "{} cannot be shown in {} bits a channel",
                        output.name(),
                        if on { 10 } else { 8 }
                    )
                })?;
        }
        screen.ten_bit = Some(on);
        if let Some((low, high)) = screen
            .connector
            .props
            .get("max bpc")
            .and_then(kms::Prop::range)
        {
            screen.wanted.max_bpc = Some(if on { high } else { 8.clamp(low, high) });
        }
        Ok(())
    }

    pub fn target(&self, output: &Output) -> Target {
        self.screen(output)
            .map_or(Target::SDR, |screen| screen.target)
    }

    /// Whether an output shows HDR; none where it cannot.
    pub fn hdr(&self, output: &Output) -> Option<bool> {
        self.screen(output)?.hdr.as_ref().map(|hdr| hdr.on)
    }

    /// The peak an output in HDR is drawn up to, in cd/m², the one it is
    /// drawn up to without one set, and whether its EDID gives that; none
    /// where it cannot show HDR.
    pub fn hdr_peak(&self, output: &Output) -> Option<(f64, f64, bool)> {
        let hdr = self.screen(output)?.hdr.as_ref()?;
        Some((hdr.levels().1, hdr.info.peak, hdr.info.peak_said))
    }

    /// How much of its light an output in HDR shows, from 0 to 1; none
    /// where it cannot show HDR.
    pub fn picture_brightness(&self, output: &Output) -> Option<f64> {
        Some(self.screen(output)?.hdr.as_ref()?.picture)
    }

    /// Dims the picture of an output in HDR to `level` of its light.
    pub fn set_picture_brightness(&mut self, output: &Output, level: f64) -> anyhow::Result<()> {
        let warmth = self.warmth;
        let screen = self
            .screen_mut(output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let Some(hdr) = &mut screen.hdr else {
            return Err(anyhow!("{} cannot show HDR", output.name()));
        };
        hdr.picture = level.clamp(0.0, 1.0);
        if screen.hdr_on() {
            shade(screen, warmth);
            self.wake();
        }
        Ok(())
    }

    /// Switches an output to HDR, 10 bits a channel and all, or back. A
    /// modeset.
    pub fn set_hdr(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        if !self.session.is_active() {
            return Err(anyhow!("the displays are with another session"));
        }
        let index = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        if self.screens[index].hdr.is_none() {
            return Err(anyhow!("{} cannot show HDR", output.name()));
        }
        if on {
            self.set_ten_bit(output, true)?;
        }
        let screen = &mut self.screens[index];
        if let Some(hdr) = &mut screen.hdr {
            hdr.on = on;
        }
        signal_hdr(screen);
        screen.retarget(self.sdr_white);
        shade(screen, self.warmth);
        Ok(())
    }

    /// Where SDR white sits on the outputs in HDR, in cd/m², and the peak
    /// each is drawn up to in place of its EDID's, as `peak` has it.
    pub fn set_hdr_levels(&mut self, sdr_white: f64, peak: impl Fn(&Output) -> Option<f64>) {
        self.sdr_white = sdr_white;
        for screen in &mut self.screens {
            let wanted = peak(&screen.output);
            let Some(hdr) = &mut screen.hdr else {
                continue;
            };
            hdr.peak = wanted;
            screen.retarget(sdr_white);
            if screen.hdr_on() {
                shade(screen, self.warmth);
            }
        }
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

    /// When a frame drawn on an output at `now` would be shown, how the
    /// display refreshes, and the sequence that refresh would have.
    pub fn next_refresh(&self, output: &Output, now: Instant) -> Option<(Instant, Refresh, u64)> {
        if let Some(display) = self.virtual_display(output) {
            return Some(display.next_refresh(now));
        }
        let screen = self.screen(output)?;
        let refresh = screen.refresh();
        let period = screen.period();
        let variable = matches!(refresh, Refresh::Variable(_));
        let at = shown_at(now, screen.refreshed, period, variable);
        let sequence = screen
            .sequence
            .map_or(0, |last| sequence_at(last, screen.refreshed, at, period));
        Some((at, refresh, sequence))
    }

    /// Target scanout time and lead matching `render()` for `output` at `now`.
    pub fn refresh_target(
        &self,
        output: &Output,
        now: Instant,
        draws: Draws,
        cursor_only: bool,
    ) -> Option<super::RefreshTarget> {
        let wait = self.wake.expected(now);
        if let Some(display) = self.virtual_display(output) {
            let period = display.period();
            let base = lead(draws.longest, wait, period);
            let chosen = if display.is_queued() {
                base.behind_one(period)
            } else {
                base
            };
            return Some(super::RefreshTarget {
                shown: display.drawn_for(now, chosen),
                period,
                variable: false,
                lead_ahead: chosen.ahead,
                lead_least: chosen.least,
            });
        }
        let screen = self.screen(output)?;
        let period = screen.period();
        let ahead = ahead_of(screen, draws, &self.wake, wait);
        let (chosen, shown) =
            target_show_time(screen, ahead, draws, &self.wake, now, period, cursor_only);
        Some(super::RefreshTarget {
            shown,
            period,
            variable: screen.following(),
            lead_ahead: chosen.ahead,
            lead_least: chosen.least,
        })
    }

    /// The time frame callbacks told on an output at `now` carry.
    pub fn callback_time(&mut self, output: &Output, now: Instant) -> Option<Instant> {
        if let Some(display) = self.virtual_display_mut(output) {
            return Some(display.callback_time(now));
        }
        let screen = self.screen_mut(output)?;
        let period = screen.period();
        let variable = matches!(screen.refresh(), Refresh::Variable(_));
        let at = callback_time(now, screen.refreshed, period, variable, screen.told);
        screen.told = Some(at);
        Some(at)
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

    /// Whether a frame drawn now could be queued on some display, or drawn
    /// to follow the one queued, frames taking as long as `draws` tells.
    pub fn takes_frame(&self, draws: Draws) -> bool {
        let now = Instant::now();
        let wait = self.wake.expected(now);
        !self.session.is_active()
            || (self.screens.is_empty() && self.virtuals.is_empty())
            || self.screens.iter().any(|screen| {
                !screen.queued
                    || screen.lost(now).is_some()
                    || ahead_of(screen, draws, &self.wake, wait).is_some()
            })
            || self.virtuals.iter().any(|display| !display.is_queued())
    }

    /// Whether a frame drawn now on an output's display is drawn to follow
    /// the one queued there, frames taking as long as `draws` tells.
    pub fn draws_ahead_on(&self, output: &Output, draws: Draws) -> bool {
        let wait = self.wake.expected(Instant::now());
        self.screen(output)
            .is_some_and(|screen| ahead_of(screen, draws, &self.wake, wait).is_some())
    }

    /// When the next frame is to be drawn: at the earliest deadline of the
    /// lit displays free to take one, else of those waiting to show one.
    /// `draws` tells how long frames took to draw lately; what the GPU is
    /// expected to wait after its rest is added to it.
    pub fn frame_due(&self, now: Instant, draws: Draws, cursor_only: bool) -> Option<Instant> {
        if !self.session.is_active() {
            return None;
        }
        let lit = || self.screens.iter().filter(|screen| !screen.dark);
        let wait = self.wake.expected(now);
        let due = |screen: &Screen| self.due_on(screen, now, draws, wait, cursor_only);
        let lit_virtuals = || self.virtuals.iter().filter(|display| !display.dark);
        let due_virtual =
            |display: &VirtualDisplay| display.due(now, |period| lead(draws.longest, wait, period));
        lit()
            .filter(|screen| !screen.queued || ahead_of(screen, draws, &self.wake, wait).is_some())
            .map(due)
            .chain(
                lit_virtuals()
                    .filter(|display| !display.is_queued())
                    .map(due_virtual),
            )
            .min()
            .or_else(|| lit().map(due).chain(lit_virtuals().map(due_virtual)).min())
    }

    fn due_on(
        &self,
        screen: &Screen,
        now: Instant,
        draws: Draws,
        wait: Duration,
        cursor_only: bool,
    ) -> Instant {
        let period = screen.period();
        deadline(
            now,
            screen.refreshed,
            screen.drawn_for.refresh(),
            period,
            ahead_of(screen, draws, &self.wake, wait)
                .unwrap_or_else(|| lead_of(screen, draws, &self.wake, now, period, cursor_only)),
            screen.following(),
            screen.queued,
        )
    }

    /// The displays a frame drawn at `now` leaves to their own deadlines:
    /// free displays at a fixed rate, and virtual ones, while another lit
    /// display's deadline has come. Each with its deadline where a frame
    /// was asked for it that it has not drawn, by this frame when `asked`:
    /// one drawn only for a display left before leaves the others to the
    /// next frame asked for, or two displays would draw for each other's
    /// deadlines with nothing asked.
    pub fn left_for_later(
        &self,
        now: Instant,
        draws: Draws,
        asked: bool,
        cursor_only: bool,
    ) -> Vec<(Output, Option<Instant>)> {
        if !self.session.is_active() {
            return Vec::new();
        }
        let wait = self.wake.expected(now);
        let screens = self
            .screens
            .iter()
            .filter(|screen| {
                !screen.dark
                    && (!screen.queued || ahead_of(screen, draws, &self.wake, wait).is_some())
            })
            .map(|screen| {
                let may_wait = !screen.queued && !screen.following();
                let due = self.due_on(screen, now, draws, wait, cursor_only);
                (&screen.output, due, may_wait, screen.asked.is_some())
            });
        let virtuals = self
            .virtuals
            .iter()
            .filter(|display| !display.dark && !display.is_queued())
            .map(|display| {
                let due = display.due(now, |period| lead(draws.longest, wait, period));
                (display.output(), due, true, display.asked.is_some())
            });
        let dues: Vec<(&Output, Instant, bool, bool)> = screens.chain(virtuals).collect();
        let times: Vec<Instant> = dues.iter().map(|&(_, due, _, _)| due).collect();
        let left = left_for_later(&times, now, draws.drawing.unwrap_or_default());
        dues.into_iter()
            .zip(left)
            .filter(|&((_, _, may_wait, _), left)| may_wait && left)
            .map(|((output, due, _, owed), _)| (output.clone(), (asked || owed).then_some(due)))
            .collect()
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

    fn render_virtuals(
        &mut self,
        shell: &mut Shell,
        now: Instant,
        asked: Option<Instant>,
        later: &[Output],
        changed: &mut Vec<Output>,
    ) {
        let active = self.session.is_active();
        for display in &mut self.virtuals {
            let shown =
                shell.outputs.contains(display.output()) && !shell.unlit.contains(display.output());
            display.dark = !active || !shown;
            if display.dark {
                display.screen.fail_captures("the output is turned off");
                continue;
            }
            if let Some(first) = asked {
                display.asked = Some(display.asked.map_or(first, |kept| kept.min(first)));
            }
            let free = !display.is_queued();
            if !free && !display.screen.waits_on_captures() || later.contains(display.output()) {
                continue;
            }
            let started = Instant::now();
            let at = display.shown_at(now);
            let ended = display.screen.draw(&mut self.gpu, shell, now, at);
            if free {
                display.drawn_for.drawn(at, ended.is_some());
                display.asked = None;
            }
            let Some(ended) = ended else {
                continue;
            };
            let output = display.output().clone();
            changed.push(output.clone());
            if !free {
                continue;
            }
            let mut flip = Flip::new(now);
            flip.started = started;
            flip.listed = started;
            flip.ended = Instant::now();
            flip.submitted = Some(flip.ended);
            flip.aimed = Some(at);
            display.queue(Queued { at, ended, flip });
            let inserted =
                self.handle
                    .insert_source(Timer::from_deadline(at), move |_, (), state| {
                        state.virtual_ticked(&output);
                        TimeoutAction::Drop
                    });
            if let Err(error) = inserted {
                warn!("a virtual display's clock stopped: {error}");
            }
        }
    }

    /// Queues a frame on every display that shows what it did and has
    /// shown its last one, those `later` aside, and hands out the pictures
    /// waiting for a frame. The outputs whose picture changed.
    pub fn render(
        &mut self,
        shell: &mut Shell,
        now: Instant,
        asked: Asked,
        pointing: Pointing,
        later: &[Output],
    ) -> Vec<Output> {
        let mut changed = Vec::new();
        self.last_ticket = None;
        let ctx = RenderPass {
            active: self.session.is_active(),
            animating: shell.animating(),
            logging: self.log.is_some(),
            now,
            asked,
            pointing,
            unfinished: std::mem::take(&mut self.waits_on_clients),
            draws: shell.performance.draws(now),
            wait: self.wake.expected(now),
        };
        // The shortest period of the displays that flipped to a frame the
        // GPU drew nothing of, and whether any frame gave the GPU work.
        let mut moved_on_planes = None;
        let mut handed = false;
        for index in 0..self.screens.len() {
            let outcome = self.render_screen(index, shell, &ctx, later, &mut changed);
            handed |= outcome.handed;
            if let Some(period) = outcome.moved_on_planes {
                moved_on_planes =
                    Some(moved_on_planes.map_or(period, |shortest: Duration| shortest.min(period)));
            }
        }
        let before_virtuals = changed.len();
        self.render_virtuals(shell, now, asked.first, later, &mut changed);
        handed |= changed.len() > before_virtuals;
        if let Some(period) = moved_on_planes.filter(|_| !handed) {
            self.keep_gpu_awake(now + period);
        }
        changed
    }

    fn render_screen(
        &mut self,
        index: usize,
        shell: &mut Shell,
        ctx: &RenderPass,
        later: &[Output],
        changed: &mut Vec<Output>,
    ) -> ScreenOutcome {
        let screen = &mut self.screens[index];
        let shown = shell.outputs.contains(&screen.output) && !shell.unlit.contains(&screen.output);
        if !ctx.active || !shown {
            turn_off_screen(screen, &self.device, ctx.active);
            return ScreenOutcome::default();
        }
        if let Some(first) = ctx.asked.first {
            screen.asked = Some(screen.asked.map_or(first, |kept| kept.min(first)));
        }
        screen.pointing = ctx.pointing;
        if later.contains(&screen.output) {
            return ScreenOutcome::default();
        }
        handle_lost_frame(screen, &mut self.log, ctx.now);
        // Its last frame not shown yet, a display draws nothing now: what
        // it would show, glass blurred and all, is only for captures. But
        // while most frames take longer than one at a time leaves them,
        // one is drawn to follow it.
        if screen.queued
            && !screen.dark
            && screen.captures.is_empty()
            && ahead_of(screen, ctx.draws, &self.wake, ctx.wait).is_none()
        {
            return ScreenOutcome::default();
        }
        if screen.fourcc().is_none() {
            let fourccs = fourccs_for(screen.ten_bit == Some(true));
            if let Err(error) = screen.make_swapchain(&self.device, &mut self.gpu, fourccs, true) {
                if !self.gpu.renderer.device_lost() {
                    warn!("{} cannot be shown: {error:#}", screen.output.name());
                }
                return ScreenOutcome::default();
            }
        }
        if ctx.asked.first.is_some() || ctx.animating || ctx.pointing.moved {
            screen.refresh_policy.note_activity();
        }
        screen.apply_refresh_policy(
            &self.device,
            self.power_saver,
            shell.desktop.idle_refresh_step_down,
            ctx.now,
        );
        if screen.dark {
            screen.dark = false;
            screen.forget_queued();
            screen.forget_contents();
            screen.flipped = None;
        }
        let ahead = screen
            .queued
            .then(|| ahead_of(screen, ctx.draws, &self.wake, ctx.wait))
            .flatten();
        if screen.queued && ahead.is_none() && screen.captures.is_empty() {
            return ScreenOutcome::default();
        }
        let started = Instant::now();
        let clear = screen.target.color(shell.desktop.look.wallpaper.primary);
        let period = screen.period();
        let cursor_only = ctx.pointing.leads && !ctx.animating;
        let (lead, at) = target_show_time(
            screen,
            ahead,
            ctx.draws,
            &self.wake,
            ctx.now,
            period,
            cursor_only,
        );
        let painted = self.gpu.output_elements(
            &screen.output,
            &screen.target,
            shell,
            at,
            true,
            &mut screen.panes,
        );
        let listed = Instant::now();
        self.commit_screen_frame(
            index,
            shell,
            ctx,
            PaintedFrame {
                painted,
                clear,
                period,
                ahead: ahead.is_some(),
                lead: lead.ahead,
                at,
                started,
                listed,
            },
            changed,
        )
    }

    fn commit_screen_frame(
        &mut self,
        index: usize,
        shell: &mut Shell,
        ctx: &RenderPass,
        mut frame: PaintedFrame,
        changed: &mut Vec<Output>,
    ) -> ScreenOutcome {
        let mut outcome = ScreenOutcome::default();
        let screen = &mut self.screens[index];
        let following = screen.following();
        let covering = shell.covering_in_front(&screen.output);
        let game = covering.map(|window| (window.id, window.frames));
        let committed = covering.map(|window| window.committed);
        let picture = Picture::of(&frame.painted);
        // Meridian's own animations are never held.
        let waits = following && game.is_some() && game == screen.game && !ctx.animating;
        // A frame showing what the last did would still flip, and under
        // VRR any flip pushes the game's next frame back by up to a
        // refresh.
        let unchanged = waits && picture.same_as(&screen.picture);
        let held = (waits && !unchanged)
            .then(|| {
                screen.held(
                    ctx.now,
                    frame.period,
                    &picture,
                    shell.desktop.full_rate_pointer,
                )
            })
            .flatten();
        let free = !screen.queued;
        let drew = ctx.logging.then(|| drew(&frame.painted.elements));
        let mut queued_or_held = held.is_some();
        if let Some((due, reason)) = held {
            self.held = Some(self.held.map_or(due, |held| held.min(due)));
            screen.hold = Some(reason);
            log_screen_hold(
                &mut self.log,
                &screen.output.name(),
                ctx.now,
                reason,
                due,
                committed,
                &picture.changes(&screen.picture),
            );
        } else if let Some(queued) = queue_screen_frame(
            screen,
            &self.device,
            &mut self.gpu,
            shell,
            &mut frame.painted,
            QueuePlan {
                clear: frame.clear,
                at: frame.at,
                logging: ctx.logging,
                has_ahead: frame.ahead,
                free,
                unchanged,
            },
        ) {
            queued_or_held = true;
            if screen.submitted.is_some() {
                self.wake.handed();
                outcome.handed = true;
                if let Some(ticket) = screen.ticket {
                    self.last_ticket = Some(self.last_ticket.map_or(ticket, |k| k.max(ticket)));
                }
            } else if !queued.direct {
                outcome.moved_on_planes = Some(frame.period);
            }
            let flip = build_screen_flip(
                screen,
                FlipInputs {
                    ctx,
                    started: frame.started,
                    listed: frame.listed,
                    at: frame.at,
                    following,
                    lead: frame.lead,
                    queued,
                    drew,
                    committed,
                    picture: &picture,
                },
            );
            record_screen_flip(screen, flip, game, frame.ahead, ctx.now, picture);
            changed.push(screen.output.clone());
        }
        if free || frame.ahead && queued_or_held {
            screen.drawn_for.drawn(frame.at, queued_or_held);
            screen.asked = None;
        } else if frame.ahead {
            screen.ahead_tried = true;
        }
        self.gpu.hand_out_drawn(
            &mut screen.captures,
            &screen.frames,
            &screen.target,
            shell.blacks_out(&screen.output),
        );
        self.gpu.hand_out(
            &mut screen.captures,
            &screen.output,
            &screen.target,
            shell,
            frame.at,
            &frame.painted,
            screen.frames.newest(),
        );
        outcome
    }

    /// The pointer moved: a commit held back for the cursor puts it where
    /// the pointer is now, while it may lead the frame (`leads`).
    pub fn pointer_moved(&mut self, shell: &Shell, leads: bool) {
        if !leads {
            return;
        }
        for screen in &self.screens {
            if !screen.holds_for_cursor() {
                continue;
            }
            // As the frame held back drew it, an animated cursor showing the
            // same image.
            let at = screen
                .flip
                .aimed
                .or_else(|| screen.drawn_for.refresh())
                .unwrap_or_else(Instant::now);
            let painted = self
                .gpu
                .cursor_elements(&screen.output, &screen.target, shell, at);
            screen.follow_cursor(&painted);
        }
    }

    /// Hands the GPU a run with nothing to draw when the pointer or a
    /// window on a plane of its own moved and the GPU would otherwise rest
    /// long enough by the next frame, at `next`, to wait to wake up for it:
    /// frames that draw nothing come between those that do, and the lead
    /// of every frame would have to cover the GPU waking up. Only while
    /// something moves: a GPU that powers down raises its clock for the
    /// first frame after a rest, which a run in the rest would forgo.
    fn keep_gpu_awake(&mut self, next: Instant) {
        if !self.wake.rests_too_long_by(next) {
            return;
        }
        match self.gpu.renderer.keep_awake() {
            Ok(()) => {
                self.wake.kept_awake(Instant::now());
                if let Some(log) = &mut self.log
                    && let Err(error) = log.event("awake", format_args!(""))
                {
                    warn!("the pacing log stops: {error}");
                    self.log = None;
                }
            }
            Err(error) if !error.is_device_lost() => {
                warn!("the GPU was not kept from resting: {error}");
            }
            Err(_) => {}
        }
    }

    fn connect(&mut self, objects: &Objects, connector: &Connector, crtc: &Crtc) -> Option<Output> {
        let name = connector.name.clone();
        if connector.non_desktop() {
            info!(
                name,
                "a display not for the desktop is left for clients to lease"
            );
            return None;
        }
        let plane = self.primary_plane(objects, crtc)?;
        let modes = &connector.modes;
        let shown = (connector.crtc == Some(crtc.handle))
            .then_some(crtc.mode)
            .flatten();
        let preferred = modes
            .iter()
            .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| modes.first())
            .copied()?;
        // The shown mode itself, since a listed twin can differ in flags
        // enough to need a modeset.
        let initial = shown
            .filter(|&shown| {
                modes
                    .iter()
                    .any(|&mode| Mode::from(mode) == Mode::from(shown))
            })
            .unwrap_or(preferred);
        let info = signal::display_info(&self.device, connector);
        let (make, product, serial) = info
            .as_ref()
            .map(|info| (info.make(), info.model(), info.serial()))
            .unwrap_or_default();
        let named = |text: Option<String>| text.unwrap_or_else(|| "Unknown".to_owned());
        let (width, height) = connector.size.unwrap_or((0, 0));
        let output = Output::new(
            name,
            PhysicalProperties {
                size: (width.cast_signed(), height.cast_signed()).into(),
                subpixel: connector.subpixel.into(),
                make: named(make),
                model: named(product),
                serial_number: named(serial),
            },
        );
        for &mode in modes {
            output.add_mode(mode.into());
        }
        output.set_preferred(preferred.into());
        output.change_current_state(Some(initial.into()), Some(Transform::Normal), None, None);
        let left_lit = objects
            .planes
            .iter()
            .filter(|lit| {
                lit.handle != plane.handle
                    && lit.crtc == Some(crtc.handle)
                    && lit.framebuffer.is_some()
            })
            .cloned()
            .collect();
        let mut screen = Screen::new(
            output.clone(),
            (connector.clone(), crtc.clone(), plane),
            left_lit,
            initial,
            longest_wait(info.as_ref()),
            self.committer(crtc),
        );
        let takes_ten = info.as_ref().is_some_and(takes_ten_bits);
        let ask = self.session.is_active();
        if let Err(error) =
            screen.make_swapchain(&self.device, &mut self.gpu, fourccs_for(takes_ten), ask)
        {
            warn!("{} cannot be driven: {error:#}", output.name());
            return None;
        }
        screen.ten_bit = (takes_ten
            && screen
                .fourcc()
                .is_some_and(|fourcc| TEN_BIT_FORMATS[..2].contains(&fourcc)))
        .then_some(true);
        screen.hdr = screen
            .ten_bit
            .and(info.as_ref())
            .and_then(|info| signal::hdr_info(info, connector))
            .map(|info| ScreenHdr {
                info,
                peak: None,
                on: false,
                picture: 1.0,
            });
        screen.scanout = self
            .gpu
            .scanout_feedback(self.card, &screen.plane_formats());
        if let Some(plane) = cursor_plane(objects, crtc, &self.screens) {
            screen.take_cursor_plane(&self.device, &mut self.gpu, plane);
        }
        // One each, for every display to have one where the card has few.
        if let Some((plane, zpos)) = overlay_plane(objects, crtc, &screen, &self.screens) {
            screen.overlays.push(Overlay::new(plane, zpos));
        }
        adopt(&mut screen, self.sdr_white, self.warmth);
        self.screens.push(screen);
        Some(output)
    }

    fn committer(&self, crtc: &Crtc) -> Committer {
        Committer::new(
            Arc::clone(self.device.card()),
            crtc.handle,
            self.failed.clone(),
        )
    }

    fn disconnect(&mut self, index: usize) -> Output {
        let mut screen = self.screens.remove(index);
        // Its CRTC is let go of before the framebuffers it shows go.
        if self.session.is_active()
            && let Err(error) = screen.turn_off(&self.device)
        {
            warn!("{} did not turn off: {error}", screen.output.name());
        }
        for capture in screen.captures {
            capture.fail("the output is gone");
        }
        screen.output
    }

    fn scan(&mut self) -> (Vec<Output>, Vec<Output>) {
        let mut objects = match self.device.objects() {
            Ok(objects) => objects,
            Err(error) => {
                warn!("cannot list the displays: {error}");
                return (Vec::new(), Vec::new());
            }
        };
        let mut unplugged = Vec::new();
        let mut index = 0;
        while index < self.screens.len() {
            let handle = self.screens[index].connector.handle;
            let connected = objects
                .connectors
                .iter()
                .any(|connector| connector.handle == handle && connector.connected);
            if connected {
                index += 1;
            } else {
                unplugged.push(self.disconnect(index));
            }
        }
        self.lend_out(&objects);
        for connector in &mut objects.connectors {
            let driven = self
                .screens
                .iter()
                .any(|screen| screen.connector.handle == connector.handle);
            if !connector.connected || connector.non_desktop() || driven {
                continue;
            }
            match self.device.probe_modes(connector.handle) {
                Ok(modes) if !modes.is_empty() => connector.modes = modes,
                Ok(_) => {}
                Err(error) => warn!("{} keeps the modes last probed: {error}", connector.name),
            }
        }
        let undriven: Vec<&Connector> = objects
            .connectors
            .iter()
            .filter(|connector| {
                connector.connected
                    && !connector.non_desktop()
                    && !self
                        .screens
                        .iter()
                        .any(|screen| screen.connector.handle == connector.handle)
            })
            .collect();
        let lent: Vec<crtc::Handle> = self
            .leases
            .given()
            .iter()
            .flat_map(|given| given.crtcs.iter().copied())
            .collect();
        let taken = self
            .screens
            .iter()
            .map(|screen| &screen.crtc)
            .chain(
                objects
                    .crtcs
                    .iter()
                    .filter(|crtc| lent.contains(&crtc.handle)),
            )
            .fold(0, |taken, crtc| taken | crtc.bit());
        let with_plane = objects
            .crtcs
            .iter()
            .filter(|crtc| self.primary_plane(&objects, crtc).is_some())
            .fold(0, |crtcs, crtc| crtcs | crtc.bit());
        let possible: Vec<u32> = undriven
            .iter()
            .map(|connector| connector.possible_crtcs & with_plane)
            .collect();
        let current: Vec<Option<usize>> = undriven
            .iter()
            .map(|connector| {
                let crtc = connector.crtc?;
                objects.crtcs.iter().position(|known| known.handle == crtc)
            })
            .collect();
        let mut plugged = Vec::new();
        for (connector, crtc) in kms::pair(&possible, &current, taken) {
            plugged.extend(self.connect(&objects, undriven[connector], &objects.crtcs[crtc]));
        }
        (plugged, unplugged)
    }

    fn lend_out(&mut self, objects: &Objects) {
        let gone: Vec<connector::Handle> = self
            .leases
            .given()
            .iter()
            .flat_map(|given| given.connectors.iter().copied())
            .filter(|handle| {
                !objects
                    .connectors
                    .iter()
                    .any(|connector| connector.handle == *handle && connector.connected)
            })
            .collect();
        self.leases.revoke(self.device.card(), &gone);
        let lendable: Vec<Lendable> = objects
            .connectors
            .iter()
            .filter(|connector| {
                self.session.is_active()
                    && connector.connected
                    && connector.non_desktop()
                    && !self
                        .leases
                        .given()
                        .iter()
                        .any(|given| given.connectors.contains(&connector.handle))
            })
            .map(|connector| Lendable {
                connector: connector.handle,
                name: connector.name.clone(),
                description: signal::display_info(&self.device, connector)
                    .and_then(|info| Some(format!("{} {}", info.make()?, info.model()?)))
                    .unwrap_or_else(|| connector.name.clone()),
            })
            .collect();
        self.leases.offer(&lendable);
    }

    fn primary_plane(&self, objects: &Objects, crtc: &Crtc) -> Option<Plane> {
        objects
            .planes
            .iter()
            .find(|plane| {
                plane.kind == PlaneType::Primary
                    && plane.shows_on(crtc)
                    && !self
                        .screens
                        .iter()
                        .any(|screen| screen.plane.handle == plane.handle)
                    && !self
                        .leases
                        .given()
                        .iter()
                        .any(|given| given.planes.contains(&plane.handle))
            })
            .cloned()
    }

    fn free_crtcs<'a>(&self, objects: &'a Objects) -> Vec<(&'a Crtc, plane::Handle)> {
        objects
            .crtcs
            .iter()
            .filter(|crtc| {
                !self
                    .screens
                    .iter()
                    .any(|screen| screen.crtc.handle == crtc.handle)
                    && !self
                        .leases
                        .given()
                        .iter()
                        .any(|given| given.crtcs.contains(&crtc.handle))
            })
            .filter_map(|crtc| Some((crtc, self.primary_plane(objects, crtc)?.handle)))
            .collect()
    }
}

/// Takes the signal as whoever had the display last left it, so that going
/// between the login screen and a session does not blank it: HDR stays HDR
/// where it is shown at 10 bits, else goes back to SDR. The display is
/// shaded at `warmth`.
fn adopt(screen: &mut Screen, sdr_white: f64, warmth: f64) {
    let signalled = signal::signalled(&screen.connector);
    let shown = signalled && screen.ten_bit == Some(true);
    if let Some(hdr) = &mut screen.hdr {
        hdr.on = shown;
    }
    if signalled || screen.hdr_on() {
        signal_hdr(screen);
    }
    screen.retarget(sdr_white);
    shade(screen, warmth);
}

fn signal_hdr(screen: &mut Screen) {
    let on = screen.hdr.as_ref().filter(|hdr| hdr.on);
    screen.wanted.colorspace = signal::colorspace(&screen.connector, on.is_some());
    screen.wanted.metadata = on.map(|hdr| signal::metadata(&hdr.info));
}

fn shade(screen: &mut Screen, kelvin: f64) -> bool {
    if screen.crtc.props.get("GAMMA_LUT").is_none() {
        return false;
    }
    if let Some(hdr) = screen.hdr.as_ref().filter(|hdr| hdr.on) {
        let gains = night_light::gains(kelvin).map(|gain| gain * hdr.picture);
        let lut = signal::pq_lut(&screen.crtc, hdr.levels(), gains);
        let shaded = lut.is_some();
        screen.wanted.lut = lut;
        return shaded;
    }
    if let Some(ramps) = &screen.gamma {
        screen.wanted.lut = Some(signal::ramps_lut(ramps));
        return true;
    }
    let size = screen.crtc.gamma_length as usize;
    // At no warmth the picture goes through as it is.
    screen.wanted.lut = (size > 0 && kelvin < f64::from(night_light::NEUTRAL))
        .then(|| signal::ramps_lut(&night_light::ramps(kelvin, size)));
    true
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

impl State {
    /// Goes to the terminal `vt`, and waits a while at most for it to be in
    /// front, so that the displays go straight from this session to what is
    /// there, such as a waiting login screen, bypassing the console.
    pub fn leave_for(&mut self, vt: i32, event_loop: &mut EventLoop<'static, State>) {
        let Some(tty) = self.tty() else {
            return;
        };
        if !tty.session.is_active() {
            return;
        }
        tty.change_vt(vt);
        let deadline = Instant::now() + LEAVING;
        while self.tty().is_some_and(|tty| tty.session.is_active()) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                warn!("virtual terminal {vt} did not come to the front");
                return;
            };
            if let Err(error) = event_loop.dispatch(Some(left), self) {
                warn!("cannot wait for virtual terminal {vt}: {error}");
                return;
            }
        }
    }

    fn tty(&mut self) -> Option<&mut Tty> {
        match &mut self.backend {
            Backend::Tty(tty) => Some(tty),
            Backend::Headless(_) | Backend::Nested(_) => None,
        }
    }

    pub(crate) fn in_front(&self) -> bool {
        match &self.backend {
            Backend::Tty(tty) => tty.session.is_active(),
            Backend::Headless(_) | Backend::Nested(_) => true,
        }
    }

    pub(crate) fn tty_scan(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        let (plugged, unplugged) = tty.scan();
        for output in &unplugged {
            self.output_unplugged(output);
        }
        for output in &plugged {
            self.output_plugged(output);
        }
        if !plugged.is_empty() {
            self.follow_hdr_levels();
            self.restore_ten_bit();
            self.restore_layout();
        }
    }

    fn tty_input(&mut self, event: libinput::Event) {
        let input = self.shell.desktop.input.clone();
        let leds = self.seat.keyboard.led_state();
        if let Some(tty) = self.tty() {
            match &event {
                libinput::Event::Device(DeviceEvent::Added(added)) => {
                    let mut device = added.device();
                    input::configure(&mut device, &input);
                    if device.has_capability(DeviceCapability::Keyboard) {
                        device.led_update(lit(leds));
                    }
                    tty.devices.push(device.clone());
                    if tty.came_back(&device) {
                        return;
                    }
                }
                libinput::Event::Device(DeviceEvent::Removed(removed)) => {
                    let device = removed.device();
                    tty.devices.retain(|known| *known != device);
                    if still_there(&device) {
                        tty.away_devices.push(device);
                        return;
                    }
                }
                _ => {}
            }
        }
        match &event {
            libinput::Event::Device(DeviceEvent::Added(added)) => {
                let device = added.device();
                let id = device.sysname().to_owned();
                // Only touchscreens and tablets on a display are calibrated.
                if device.has_capability(DeviceCapability::TabletTool)
                    && device.config_calibration_has_matrix()
                {
                    self.display_pens.insert(id);
                }
                self.device_added(&device);
            }
            libinput::Event::Device(DeviceEvent::Removed(removed)) => {
                self.input_device_gone(&removed.device());
            }
            _ => self.process_input(event),
        }
    }

    fn input_device_gone(&mut self, device: &libinput::Device) {
        self.display_pens.remove(device.sysname());
        self.device_removed(device);
    }

    fn read_input_now(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        if let Err(error) = tty.libinput.dispatch() {
            warn!("the input devices could not be read: {error}");
        }
        let events: Vec<_> = tty.libinput.clone().collect();
        for event in events {
            self.tty_input(event);
        }
    }

    fn tty_session(&mut self, change: Change) {
        let strength = self.shell.desktop.vibration.strength;
        let Some(tty) = self.tty() else {
            return;
        };
        match change {
            Change::Paused => {
                info!("the session is paused");
                tty.libinput.suspend();
                if let Some(motor) = tty.motor.take() {
                    tty.session.close_device(motor.into_fd());
                }
                self.tell_motor();
                let Some(tty) = self.tty() else {
                    return;
                };
                tty.let_go(false);
                tty.leases.offer(&[]);
                self.read_input_now();
                self.reconsider_light();
                self.reconsider_accelerometer();
            }
            Change::Activated => {
                info!("the session is back");
                if let Some(node) = tty.gpu.node() {
                    console::draw_first(&tty.device, node.dev_id());
                }
                if tty.libinput.resume().is_err() {
                    warn!("the input devices did not come back");
                }
                tty.motor = open_motor(&tty.session, strength);
                self.tell_motor();
                self.read_input_now();
                let gone = self
                    .tty()
                    .map(|tty| std::mem::take(&mut tty.away_devices))
                    .unwrap_or_default();
                for device in &gone {
                    self.input_device_gone(device);
                }
                let Some(tty) = self.tty() else {
                    return;
                };
                let objects = tty.device.objects().ok();
                for screen in &mut tty.screens {
                    screen.taken_back();
                    screen.refresh_policy.invalidate_probe();
                    if let Some(objects) = &objects {
                        screen.read_again(objects);
                    }
                    adopt(screen, tty.sdr_white, tty.warmth);
                }
                self.tty_scan();
                self.curtain_returning();
                // Another session may have left the link otherwise, and one
                // started away from the front could not set it.
                self.restore_ten_bit();
                self.restore_hdr();
                self.reconsider_light();
                self.reconsider_accelerometer();
                self.queue_frame();
            }
        }
    }

    fn tty_failed(&mut self, failed: &Failed) {
        let Some(tty) = self.tty() else {
            return;
        };
        let Some(screen) = tty.screens.iter_mut().find(|screen| {
            screen.crtc.handle == failed.crtc
                && screen
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.serial == failed.serial)
        }) else {
            return;
        };
        warn!(
            "{} did not take its frame ({}): {}",
            screen.output.name(),
            screen
                .pending
                .as_ref()
                .map_or("", |pending| pending.what.as_str()),
            failed.error,
        );
        screen.commit_failed(&failed.error);
        self.queue_frame();
    }

    fn tty_power_saver(&mut self, saving: bool) {
        let Some(tty) = self.tty() else {
            return;
        };
        if tty.power_saver == saving {
            return;
        }
        tty.power_saver = saving;
        meridian_realtime::set_power_saver(saving);
        self.tty_refresh_policy();
    }

    pub(crate) fn tty_refresh_policy(&mut self) {
        let idle_enabled = self.shell.desktop.idle_refresh_step_down;
        let now = Instant::now();
        let Some(tty) = self.tty() else {
            return;
        };
        let saving = tty.power_saver;
        let mut changed = false;
        for screen in &mut tty.screens {
            changed |= screen.apply_refresh_policy(&tty.device, saving, idle_enabled, now);
        }
        if changed {
            self.queue_frame();
        }
    }

    fn arm_tty_idle_refresh(&mut self, now: Instant) {
        let Some(tty) = self.tty() else {
            return;
        };
        let mut any_idle = false;
        for screen in &mut tty.screens {
            if !screen.queued && !screen.dark {
                screen.refresh_policy.note_idle(now);
                any_idle = true;
            }
        }
        if !any_idle || tty.idle_refresh_armed {
            return;
        }
        tty.idle_refresh_armed = true;
        let _ =
            tty.handle
                .insert_source(Timer::from_duration(refresh::IDLE_DWELL), |_, (), state| {
                    state.tty_idle_refresh();
                    TimeoutAction::Drop
                });
    }

    fn tty_idle_refresh(&mut self) {
        let idle_enabled = self.shell.desktop.idle_refresh_step_down;
        let animating = self.shell.animating();
        let now = Instant::now();
        let Some(tty) = self.tty() else {
            return;
        };
        tty.idle_refresh_armed = false;
        if !idle_enabled || animating {
            return;
        }
        let saving = tty.power_saver;
        let mut changed = false;
        let mut next_due: Option<Duration> = None;
        for screen in &mut tty.screens {
            if !screen.queued && !screen.dark {
                changed |= screen.apply_refresh_policy(&tty.device, saving, true, now);
                if let Some(remaining) = screen.refresh_policy.idle_remaining(now) {
                    next_due = Some(next_due.map_or(remaining, |best| best.min(remaining)));
                }
            }
        }
        if let Some(delay) = next_due {
            tty.idle_refresh_armed = true;
            let _ = tty
                .handle
                .insert_source(Timer::from_duration(delay), |_, (), state| {
                    state.tty_idle_refresh();
                    TimeoutAction::Drop
                });
        }
        if changed {
            self.queue_frame();
        }
    }

    fn tty_flips(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        let flips = match tty.device.flips() {
            Ok(flips) => flips,
            Err(error) => {
                warn!("{error}");
                return;
            }
        };
        for flip in flips {
            self.tty_shown(flip);
        }
    }

    fn virtual_ticked(&mut self, output: &Output) {
        let Some(tty) = self.tty() else {
            return;
        };
        let Some(tick) = tty
            .virtual_display_mut(output)
            .and_then(VirtualDisplay::ticked)
        else {
            return;
        };
        if let Some(log) = &mut tty.log
            && let Err(error) = log.write(
                &output.name(),
                tick.at,
                u32::try_from(tick.sequence).ok(),
                &tick.flip,
                false,
                tick.late,
            )
        {
            warn!("the pacing log stops: {error}");
            tty.log = None;
        }
        self.shell
            .performance
            .shown(tick.flip.ended, tick.at, tick.late, None);
        if self.frame_queued() {
            self.queue_frame();
        }
    }

    fn tty_shown(&mut self, flip: KmsFlip) {
        let Some(tty) = self.tty() else {
            return;
        };
        let monotonic = tty.device.caps().monotonic;
        let mut shown = None;
        if let Some(screen) = tty
            .screens
            .iter_mut()
            .find(|screen| screen.crtc.handle == flip.crtc)
        {
            if tty.log.is_some() {
                screen.flip.fenced = screen.pending.as_ref().and_then(screen::Pending::fenced);
            }
            if let (Some(ticket), Some(submitted), Some(drawn)) = (
                screen.flip.ticket,
                screen.flip.submitted,
                screen.pending.as_ref().and_then(screen::Pending::drawn),
            ) {
                tty.wake
                    .shown(ticket, submitted, drawn, screen.flip.unfinished);
            }
            let commit_at = screen
                .pending
                .as_ref()
                .map_or(screen.flip.frame, |pending| pending.at);
            screen.shown();
            let now = Instant::now();
            let (stamped, hw_clock) = flip_shown_timestamp(
                flip.time,
                clock::now(),
                now,
                commit_at,
                monotonic,
                screen.flip.torn,
            );
            let period = screen.period();
            screen.refreshed = if screen.following() {
                screen.grid.forget();
                stamped
            } else {
                screen.grid.place(stamped, period)
            };
            screen.sequence = Some(u64::from(flip.sequence));
            let late = screen
                .flip
                .aimed
                .is_some_and(|aimed| screen.refreshed > aimed + period / 2);
            let game_commits = std::mem::take(&mut screen.queued_game_commits);
            let game = game_commits > 0;
            let cadence = flip_cadence(screen, game, period);
            screen.flip.hitch = hitch(
                screen.refreshed,
                screen.flipped,
                screen.flip.asked,
                screen.flip.aimed,
                period,
                cadence,
            );
            screen.flipped = Some(screen.refreshed);
            if game {
                screen.rhythm.shown(screen.refreshed, game_commits);
            }
            screen.flip.moved = screen.take_cursor_moved();
            if let Some(log) = &mut tty.log
                && let Err(error) = log.write(
                    &screen.output.name(),
                    stamped,
                    Some(flip.sequence),
                    &screen.flip,
                    game,
                    late,
                )
            {
                warn!("the pacing log stops: {error}");
                tty.log = None;
            }
            if let Some(feedback) = screen.feedback.take() {
                send_flip_feedback(feedback, screen, flip.sequence, hw_clock);
            }
            let drawn = screen.flip.ended;
            let hitch = screen.flip.hitch;
            let followed = tty.session.is_active() && screen.commit_ahead(&tty.device);
            shown = Some((drawn, screen.refreshed, late, hitch, followed));
        }
        if let Some((drawn, refreshed, late, hitch, followed)) = shown {
            self.shell.performance.shown(drawn, refreshed, late, hitch);
            if !followed && self.shell.desktop.idle_refresh_step_down && !self.shell.animating() {
                self.arm_tty_idle_refresh(refreshed);
            }
            // Its commit held back, the cursor goes where the pointer is.
            if followed {
                let leads = self.cursor_leads();
                self.backend.pointer_moved(&self.shell, leads);
            }
        }
        if self.frame_queued() {
            self.queue_frame();
        }
    }
}

impl Tty {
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

fn send_flip_feedback(feedback: Presented, screen: &Screen, sequence: u32, hw_clock: bool) {
    let mut flags = Kind::Vsync | Kind::HwCompletion;
    flags.set(Kind::HwClock, hw_clock);
    flags.set(Kind::ZeroCopy, screen.flip.direct);
    flags.set(Kind::Vsync, !screen.flip.torn);
    feedback.presented(
        clock::of(screen.refreshed),
        screen.refresh(),
        u64::from(sequence),
        flags,
    );
}

fn flip_shown_timestamp(
    event_time: Duration,
    clock_now: Duration,
    received: Instant,
    committed_at: Instant,
    monotonic: bool,
    torn: bool,
) -> (Instant, bool) {
    if !monotonic {
        return (received, false);
    }
    let stamped = received
        .checked_sub(clock_now.saturating_sub(event_time))
        .unwrap_or(received);
    // Some drivers stamp async page-flip events with the preceding vblank.
    if torn && stamped < committed_at {
        return (received, false);
    }
    (stamped, true)
}

fn flip_cadence(screen: &Screen, game: bool, period: Duration) -> Duration {
    cadence_for(
        &screen.rhythm,
        screen.following(),
        game,
        screen.flip.lead,
        period,
    )
}

fn cadence_for(
    rhythm: &super::rhythm::Rhythm,
    following: bool,
    game: bool,
    lead: Option<Duration>,
    period: Duration,
) -> Duration {
    let within_period = lead.is_some_and(|lead| lead <= period);
    if !game || !within_period {
        return period;
    }
    if following {
        rhythm.steady_interval(period).unwrap_or(period)
    } else {
        period.saturating_mul(rhythm.steady_multiple(period))
    }
}

fn ahead_of(screen: &Screen, draws: Draws, wake: &Wake, wait: Duration) -> Option<Lead> {
    let period = screen.period();
    screen
        .draws_ahead()
        .then(|| ahead_lead(draws, wake, wait, period))
        .flatten()
}

fn lead_of(
    screen: &Screen,
    draws: Draws,
    wake: &Wake,
    now: Instant,
    period: Duration,
    cursor_only: bool,
) -> Lead {
    let last = if screen.flip.direct {
        LastFlip::DirectScanout
    } else if screen.flipped.is_some() && screen.flip.submitted.is_none() {
        LastFlip::CursorOnly {
            shown: screen.cursor_shown(),
        }
    } else {
        LastFlip::Drawn
    };
    if uses_direct_lead(last, cursor_only) {
        return direct_lead(period);
    }
    let wait = wake.expected(now);
    let lead = match draws.longest.or(draws.before) {
        Some(draw) if after_a_rest(wake, now, period) => rested_lead(draw, wait, period),
        draw => lead(draw, wait, period),
    };
    if screen.queued {
        lead.behind_one(period)
    } else {
        lead
    }
}

fn fourccs_for(ten_bit: bool) -> &'static [u32] {
    if ten_bit {
        &TEN_BIT_FORMATS
    } else {
        &EIGHT_BIT_FORMATS
    }
}

fn cursor_plane(objects: &Objects, crtc: &Crtc, screens: &[Screen]) -> Option<Plane> {
    objects
        .planes
        .iter()
        .find(|plane| {
            plane.kind == PlaneType::Cursor
                && plane.shows_on(crtc)
                && !screens.iter().any(|screen| {
                    screen
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| cursor.plane.handle == plane.handle)
                })
        })
        .cloned()
}

fn overlay_plane(
    objects: &Objects,
    crtc: &Crtc,
    screen: &Screen,
    screens: &[Screen],
) -> Option<(Plane, AssignedZpos)> {
    let primary_zpos = Zpos::of(&screen.plane)?;
    let cursor_zpos = screen.cursor.as_ref().and_then(|c| Zpos::of(&c.plane));
    let index = screen.overlays.len() as u64;
    objects.planes.iter().find_map(|plane| {
        if plane.kind != PlaneType::Overlay || !plane.shows_on(crtc) {
            return None;
        }
        let taken = screens.iter().any(|seen| {
            seen.overlays
                .iter()
                .any(|overlay| overlay.plane.handle == plane.handle)
        });
        if taken {
            return None;
        }
        let zpos = choose_zpos(Zpos::of(plane)?, primary_zpos, cursor_zpos, index)?;
        Some((plane.clone(), zpos))
    })
}

fn gpu_path(seat: &str) -> anyhow::Result<PathBuf> {
    let cards = seat_cards(seat).context("looking for the seat's GPUs")?;
    let boots = |card: &udev::Device| {
        card.parent_with_subsystem("pci")
            .ok()
            .flatten()
            .and_then(|pci| pci.attribute_value("boot_vga").map(|boot| boot == "1"))
            .unwrap_or(false)
    };
    if let Some(path) = cards
        .iter()
        .filter(|card| boots(card))
        .find_map(udev::Device::devnode)
    {
        return Ok(path.to_owned());
    }
    let mut paths: Vec<PathBuf> = cards
        .iter()
        .filter_map(|card| card.devnode().map(Path::to_owned))
        .collect();
    paths.sort();
    let primary = |path: &&PathBuf| {
        DrmNode::from_path(path)
            .ok()
            .filter(|node| node.ty() == NodeType::Primary)
    };
    paths
        .iter()
        .filter_map(|path| Some((path, primary(&path)?)))
        .find(|(_, node)| {
            node.node_with_type(NodeType::Render)
                .is_some_and(|render| render.is_ok())
        })
        .map(|(path, _)| path)
        .or_else(|| paths.iter().find(|path| primary(path).is_some()))
        .cloned()
        .ok_or_else(|| anyhow!("the seat {seat} has no GPU"))
}

fn seat_cards(seat: &str) -> std::io::Result<Vec<udev::Device>> {
    let mut enumerator = udev::Enumerator::new()?;
    enumerator.match_subsystem("drm")?;
    enumerator.match_sysname("card[0-9]*")?;
    Ok(enumerator
        .scan_devices()?
        .filter(|card| {
            card.property_value("ID_SEAT")
                .map_or(seat == "seat0", |id| id == seat)
        })
        .collect())
}

fn still_there(device: &libinput::Device) -> bool {
    Path::new("/sys/class/input")
        .join(device.sysname())
        .exists()
}

fn lit(leds: LedState) -> libinput::Led {
    let mut lit = libinput::Led::empty();
    lit.set(libinput::Led::NUMLOCK, leds.num);
    lit.set(libinput::Led::CAPSLOCK, leds.caps);
    lit.set(libinput::Led::SCROLLLOCK, leds.scroll);
    lit
}

/// One period at the display's lowest VRR rate from its EDID plus 2 Hz of
/// margin, at most 1/30 s.
fn longest_wait(info: Option<&Info>) -> Duration {
    let lowest = info.and_then(|info| {
        info.edid()?
            .display_descriptors()
            .iter()
            .find_map(libdisplay_info::edid::DisplayDescriptorRef::range_limits)
            .map(|limits| limits.min_vert_rate_hz)
    });
    let hertz = lowest
        .filter(|&hertz| hertz > 0)
        .map_or(30, |hertz| (hertz + 2).max(30));
    Duration::from_secs(1) / hertz.cast_unsigned()
}

fn takes_ten_bits(info: &Info) -> bool {
    info.edid()
        .and_then(|edid| edid.video_input_digital()?.color_bit_depth)
        .is_some_and(|bits| bits >= 10)
}

fn watch_seat(
    handle: &LoopHandle<'static, State>,
    session: &Session,
    woken: PingSource,
    libinput: &Libinput,
    dev_id: libc::dev_t,
) -> anyhow::Result<()> {
    let mut events = libinput.clone();
    let inputs = libinput
        .as_fd()
        .try_clone_to_owned()
        .context("watching the input devices")?;
    insert(
        handle,
        Generic::new(inputs, Interest::READ, Trigger::Level),
        move |_, _, state| {
            if let Err(error) = events.dispatch() {
                warn!("the input devices could not be read: {error}");
            }
            for event in &mut events {
                state.tty_input(event);
            }
            Ok(PostAction::Continue)
        },
    )?;
    let changes = session.clone();
    insert(
        handle,
        Generic::new(
            session.watched().context("watching the seat")?,
            Interest::READ,
            Trigger::Level,
        ),
        move |_, _, state| match changes.dispatch() {
            Ok(heard) => {
                for change in heard {
                    state.tty_session(change);
                }
                Ok(PostAction::Continue)
            }
            Err(error) => {
                warn!("the seat is no longer heard: {error}");
                Ok(PostAction::Remove)
            }
        },
    )?;
    let changes = session.clone();
    insert(handle, woken, move |(), (), state| {
        for change in changes.dispatch().unwrap_or_default() {
            state.tty_session(change);
        }
    })?;
    let monitor = udev::MonitorBuilder::new()
        .and_then(|monitor| monitor.match_subsystem("drm"))
        .and_then(udev::MonitorBuilder::listen)
        .context("watching the seat's displays")?;
    insert(
        handle,
        Generic::new(monitor, Interest::READ, Trigger::Level),
        move |_, monitor, state| {
            let mut scan = false;
            for event in monitor.as_ref().iter() {
                scan |=
                    event.event_type() == udev::EventType::Change && event.devnum() == Some(dev_id);
            }
            if scan {
                state.tty_scan();
            }
            Ok(PostAction::Continue)
        },
    )?;
    Ok(())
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

fn open_motor(session: &Session, strength: f64) -> Option<motor::Motor> {
    let (path, drive, gain) = motor::found(Path::new("/sys/class/input"), udev_property)?;
    let fd = session
        .open_device(&path)
        .inspect_err(|error| warn!("the motor at {} is not opened: {error}", path.display()))
        .ok()?;
    motor::Motor::open(fd, path, &drive, gain, strength)
        .map_err(|fd| session.close_device(fd))
        .ok()
}

fn udev_property(syspath: &Path, key: &str) -> Option<String> {
    let device = udev::Device::from_syspath(&std::fs::canonicalize(syspath).ok()?).ok()?;
    let value = device.property_value(key)?;
    Some(value.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_flip_with_stale_vblank_timestamp_falls_back_to_receipt_time() {
        let clock_now = Duration::from_secs(100);
        let received = Instant::now();
        let frame_started = received
            .checked_sub(Duration::from_millis(1))
            .expect("frame started before receipt");
        let stale_vblank = clock_now.saturating_sub(Duration::from_millis(5));
        assert_eq!(
            flip_shown_timestamp(stale_vblank, clock_now, received, frame_started, true, true),
            (received, false)
        );
        // Synchronous flips preserve their hardware vblank timestamp.
        let expected_vblank = received
            .checked_sub(Duration::from_millis(5))
            .expect("vblank before receipt");
        assert_eq!(
            flip_shown_timestamp(
                stale_vblank,
                clock_now,
                received,
                frame_started,
                true,
                false
            ),
            (expected_vblank, true)
        );
        let mid_frame_vblank = clock_now.saturating_sub(Duration::from_micros(600));
        let committed_at = received
            .checked_sub(Duration::from_micros(400))
            .expect("commit before receipt");
        assert_eq!(
            flip_shown_timestamp(
                mid_frame_vblank,
                clock_now,
                received,
                committed_at,
                true,
                true
            ),
            (received, false)
        );
        // Async flips carrying a current timestamp retain HwClock.
        let fresh = clock_now.saturating_sub(Duration::from_micros(200));
        let expected_fresh = received
            .checked_sub(Duration::from_micros(200))
            .expect("fresh before receipt");
        assert_eq!(
            flip_shown_timestamp(fresh, clock_now, received, frame_started, true, true),
            (expected_fresh, true)
        );
    }

    #[test]
    fn vrr_steady_90hz_reports_no_hitch_on_pace_and_counts_real_drops() {
        let hz144 = Duration::from_nanos(6_944_444);
        let hz90 = Duration::from_nanos(11_111_111);
        let lead = Some(Duration::from_micros(2_500));
        let start = Instant::now();
        let mut rhythm = super::super::rhythm::Rhythm::default();
        for step in 0..=4 {
            rhythm.shown(start + hz90 * step, 1);
        }
        let flipped = start + hz90 * 4;
        let cadence = cadence_for(&rhythm, true, true, lead, hz144);
        assert_eq!(cadence, hz90);
        // An early wakeup before flipped + min_period does not flag an on-pace 90 Hz flip.
        let early_ask = Some(flipped + Duration::from_millis(1));
        assert_eq!(
            hitch(
                flipped + hz90,
                Some(flipped),
                early_ask,
                None,
                hz144,
                cadence
            ),
            None
        );
        // A real drop past the steady 90 Hz cadence still counts as skipped.
        assert_eq!(
            hitch(
                flipped + hz90 + hz144,
                Some(flipped),
                early_ask,
                None,
                hz144,
                cadence
            ),
            Some((hz144, 1))
        );
        // Slow compositor lead disables steady-cadence suppression.
        assert_eq!(
            cadence_for(&rhythm, true, true, Some(hz144 * 2), hz144),
            hz144
        );
    }

    #[test]
    fn select_frame_elements_preserves_painted_when_needed_and_clears_cursor_on_drain() {
        use crate::geometry::Rectangle;
        use crate::scene::{Draw, Element, Id};

        let solid = |id| {
            Element::new(
                id,
                Rectangle::new((0, 0).into(), (10, 10).into()),
                Draw::Solid([1.0, 0.0, 0.0, 1.0]),
            )
        };
        let (cursor, window) = (Id::new(), Id::new());

        let mut kept = crate::render::Painted {
            elements: vec![solid(cursor), solid(window)],
            cursor: 0..1,
            wallpaper: 2,
        };
        let frame_ids: Vec<Id> = select_frame_elements(&mut kept, false, true)
            .into_iter()
            .map(|el| el.id)
            .collect();
        assert_eq!(frame_ids, vec![cursor, window]);
        let capture_ids: Vec<Id> = kept.without_cursor().into_iter().map(|el| el.id).collect();
        assert_eq!(capture_ids, vec![window]);

        let mut drained = crate::render::Painted {
            elements: vec![solid(cursor), solid(window)],
            cursor: 0..1,
            wallpaper: 2,
        };
        let frame_ids: Vec<Id> = select_frame_elements(&mut drained, false, false)
            .into_iter()
            .map(|el| el.id)
            .collect();
        assert_eq!(frame_ids, vec![cursor, window]);
        assert!(drained.elements.is_empty());
        assert_eq!(drained.cursor, 0..0);
        assert_eq!(drained.wallpaper, 0);
        assert!(drained.without_cursor().is_empty());

        let mut on_plane = crate::render::Painted {
            elements: vec![solid(cursor), solid(window)],
            cursor: 0..1,
            wallpaper: 2,
        };
        let frame_ids: Vec<Id> = select_frame_elements(&mut on_plane, true, false)
            .into_iter()
            .map(|el| el.id)
            .collect();
        assert_eq!(frame_ids, vec![window]);
        assert_eq!(on_plane.elements.len(), 2);
        assert_eq!(on_plane.cursor, 0..1);
    }
}
