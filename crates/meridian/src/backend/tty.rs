//! The displays and input devices of a seat, taken over from a virtual
//! terminal through the session's seat manager.

use std::{
    os::fd::{AsFd, AsRawFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use smithay::{
    backend::{
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, NodeType,
            Planes, VrrSupport,
            compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement},
            exporter::gbm::{GbmFramebufferExporter, NodeFilter},
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        egl::{EGLDevice, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            Color32F,
            element::{
                Element, Id, Kind as ElementKind, RenderElementPresentationState,
                RenderElementStates, RenderingReason,
            },
            utils::CommitCounter,
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu},
    },
    desktop::utils::OutputPresentationFeedback,
    input::keyboard::LedState,
    output::{Mode, Output, PhysicalProperties},
    reexports::{
        calloop::{EventLoop, LoopHandle},
        drm::{
            Device as _,
            control::{
                AtomicCommitFlags, Device as _, ModeTypeFlags, PropertyValueSet, RawResourceHandle,
                atomic::AtomicModeReq, connector, crtc, property,
            },
        },
        input::{
            self as libinput, AccelProfile as LibinputAccel, ClickMethod as LibinputClick,
            DeviceCapability, Libinput, ScrollMethod, SendEventsMode,
            event::switch::Switch as LibinputSwitch,
        },
        rustix::fs::OFlags,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
        wayland_server::DisplayHandle,
    },
    utils::{Clock, DeviceFd, Monotonic, Physical, Rectangle, Scale, Time, Transform},
    wayland::dmabuf::DmabufFeedback,
    wayland::presentation::Refresh,
};
use smithay_drm_extras::{
    display_info,
    drm_scanner::{DrmScanEvent, DrmScanner},
};
use tracing::{info, warn};

use super::{
    Backend,
    flip_log::{Flip, FlipLog},
    gpu::{Capture, Gpu},
    lease::Leases,
    rhythm::Rhythm,
    signal::{self, HdrInfo},
};
use crate::{
    color::Description,
    config::RendererKind,
    night_light,
    outputs::gamma::Ramps,
    render::{OutputElement, glass::Panes, target::Target},
    renderer::GpuRenderer,
    settings::{AccelProfile, ClickMethod, Input, SendEvents},
    state::{FRAME, Shell, State, refresh_period},
    window::WindowId,
};

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;

const KEY_A_CODE: u32 = 30;
const SDR_WHITE: f64 = 203.0;
/// Formats the displays are scanned out in, preferred first: ten bits a
/// channel where the GPU and display take them, eight where not.
const COLOR_FORMATS: [Fourcc; 4] = [
    TEN_BIT_FORMATS[0],
    TEN_BIT_FORMATS[1],
    EIGHT_BIT_FORMATS[0],
    EIGHT_BIT_FORMATS[1],
];
const TEN_BIT_FORMATS: [Fourcc; 2] = [Fourcc::Argb2101010, Fourcc::Abgr2101010];
const EIGHT_BIT_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Abgr8888];

const CONNECTOR_STATE: &[&str] = &["CRTC_ID", "Colorspace", "HDR_OUTPUT_METADATA"];
const CRTC_STATE: &[&str] = &["ACTIVE", "VRR_ENABLED"];
const PLANE_STATE: &[&str] = &[
    "FB_ID", "CRTC_ID", "SRC_X", "SRC_Y", "SRC_W", "SRC_H", "CRTC_X", "CRTC_Y", "CRTC_W", "CRTC_H",
];

const LEAVING: Duration = Duration::from_secs(1);

/// Under VRR every queued frame starts a refresh, so another client's change
/// waits up to this long for the game's next frame instead of breaking its
/// pace.
const GAME_HOLD: Duration = Duration::from_millis(33);

/// Margin a frame's drawing starts ahead of its refresh beyond the longest
/// recent draw, and the least lead there is. The draw is CPU time; the GPU,
/// the vertical blank and the commit come after it. Measured on an RX 5700
/// XT at 144 Hz, a flip made it nearly always with 3 ms left after the CPU
/// was done, and missed 2-3% of the time with 1-2 ms.
const DRAW_MARGIN: Duration = Duration::from_millis(2);
const LEAST_LEAD: Duration = Duration::from_millis(3);

const CLOSEFB: libc::c_ulong = 0xC008_64D0;

const AMDGPU_SCHED: libc::c_ulong = 0x4010_6455;
const PROCESS_PRIORITY_OVERRIDE: u32 = 1;
const PRIORITY_HIGH: u32 = 512;

pub struct Tty {
    pub gpu: Gpu,
    sampled: Option<DmabufFeedback>,
    session: LibSeatSession,
    libinput: Libinput,
    pub(super) outputs: DrmOutputManager<Allocator, Exporter, (), DrmDeviceFd>,
    pub(super) scanner: DrmScanner,
    screens: Vec<Screen>,
    pub(super) leases: Option<Leases>,
    devices: Vec<libinput::Device>,
    console: Console,
    warmth: f64,
    sdr_white: f64,
    held: Option<Instant>,
    log: Option<FlipLog>,
}

#[derive(Default)]
struct Console {
    values: Vec<(RawResourceHandle, property::Handle, property::RawValue)>,
    /// Each CRTC's `MODE_ID` and the mode it showed. The console's blob of
    /// it goes once a frame of ours replaces it, so a new one is made.
    modes: Vec<(
        crtc::Handle,
        property::Handle,
        Option<smithay::reexports::drm::control::Mode>,
    )>,
}

struct Screen {
    output: Output,
    crtc: crtc::Handle,
    modes: Vec<smithay::reexports::drm::control::Mode>,
    drm: DrmOutput<Allocator, Exporter, (), DrmDeviceFd>,
    queued: bool,
    feedback: Option<OutputPresentationFeedback>,
    states: RenderElementStates,
    scanout: Option<DmabufFeedback>,
    dark: bool,
    gamma: Option<Ramps>,
    ten_bit: Option<bool>,
    hdr: Option<ScreenHdr>,
    target: Target,
    captures: Vec<Capture>,
    panes: Panes,
    game: Option<(WindowId, u64)>,
    queued_at: Instant,
    flip: Flip,
    hold: Option<&'static str>,
    direct: bool,
    queued_game: bool,
    picture: Picture,
    drawn_for: Option<Instant>,
    refreshed: Instant,
    sequence: Option<u64>,
    rhythm: Rhythm,
    longest: Duration,
}

#[derive(Debug)]
struct ScreenHdr {
    info: HdrInfo,
    peak: Option<f64>,
    on: bool,
    picture: f64,
}

impl ScreenHdr {
    fn of(device: &DrmDevice, connector: connector::Handle) -> Option<Self> {
        Some(Self {
            info: signal::hdr_info(device, connector)?,
            peak: None,
            on: false,
            picture: 1.0,
        })
    }

    fn levels(&self) -> (f64, f64) {
        (self.info.black, self.peak.unwrap_or(self.info.peak))
    }
}

impl Screen {
    fn hdr_on(&self) -> bool {
        self.hdr.as_ref().is_some_and(|hdr| hdr.on)
    }

    /// Takes the signal as whoever had the display last left it, so that
    /// going between the login screen and a session does not blank it: HDR
    /// stays HDR where it is shown at 10 bits, else goes back to SDR. While
    /// in front, the signal is set and the display shaded at `warmth`.
    fn adopt(&mut self, device: &DrmDevice, sdr_white: f64, warmth: Option<f64>) {
        let connectors = self.connectors();
        let signalled = connectors
            .iter()
            .any(|&connector| signal::signalled(device, connector));
        let shown = signalled && self.ten_bit == Some(true);
        if let Some(hdr) = &mut self.hdr {
            hdr.on = shown;
        }
        self.retarget(sdr_white);
        let Some(warmth) = warmth else {
            return;
        };
        if signalled && !self.hdr_on() {
            for &connector in &connectors {
                if let Err(error) = signal::signal(device, connector, None) {
                    warn!("{} may stay in HDR: {error}", self.output.name());
                }
            }
        }
        shade(device, self, warmth);
    }

    fn let_go(&self, device: &DrmDevice) {
        let neutral = f64::from(night_light::NEUTRAL);
        match self.hdr.as_ref().filter(|hdr| hdr.on) {
            Some(hdr) => {
                if let Err(error) = signal::pq_lut(device, self.crtc, hdr.levels(), [1.0; 3]) {
                    warn!("{} is left without HDR: {error}", self.output.name());
                }
            }
            None => warm(device, self.crtc, neutral),
        }
    }

    fn connectors(&self) -> Vec<connector::Handle> {
        self.drm
            .with_compositor(|compositor| compositor.current_connectors().into_iter().collect())
    }

    fn retarget(&mut self, sdr_white: f64) {
        let target = match self.hdr.as_ref().filter(|hdr| hdr.on) {
            Some(hdr) => {
                let (black, peak) = hdr.levels();
                Target::of(Description::hdr(black, peak, sdr_white.min(peak)))
            }
            None => Target::SDR,
        };
        if target != self.target {
            self.target = target;
            // What is drawn changes color without changing otherwise.
            self.drm.reset_buffers();
        }
    }
}

#[derive(Default, PartialEq)]
struct Picture {
    pointer: Vec<Mark>,
    rest: Vec<Mark>,
}

#[derive(PartialEq)]
struct Mark {
    id: Id,
    kind: &'static str,
    commit: CommitCounter,
    geometry: Rectangle<i32, Physical>,
    alpha: u32,
}

/// How many changes a line of the pacing log names at most.
const CHANGES_LOGGED: usize = 6;

impl Picture {
    fn of(elements: &[OutputElement], scale: Scale<f64>) -> Self {
        let mut picture = Self::default();
        for element in elements {
            let mark = Mark {
                id: element.id().clone(),
                kind: kind(element),
                commit: element.current_commit(),
                geometry: element.geometry(scale),
                alpha: element.alpha().to_bits(),
            };
            if element.kind() == ElementKind::Cursor {
                picture.pointer.push(mark);
            } else {
                picture.rest.push(mark);
            }
        }
        picture
    }

    fn changes(&self, before: &Self) -> String {
        let mut changes = Vec::new();
        for (now, then) in [(&self.rest, &before.rest), (&self.pointer, &before.pointer)] {
            for mark in now {
                let change = match then.iter().find(|old| old.id == mark.id) {
                    None => "new",
                    Some(old) if old.commit != mark.commit => "commit",
                    Some(old) if old.geometry != mark.geometry => "moved",
                    Some(old) if old.alpha != mark.alpha => "alpha",
                    Some(_) => continue,
                };
                changes.push(format!("{}:{change}", mark.kind));
            }
            for old in then
                .iter()
                .filter(|old| !now.iter().any(|mark| mark.id == old.id))
            {
                changes.push(format!("{}:gone", old.kind));
            }
        }
        if changes.is_empty() {
            return "none".to_owned();
        }
        let more = changes.len().saturating_sub(CHANGES_LOGGED);
        changes.truncate(CHANGES_LOGGED);
        if more > 0 {
            changes.push(format!("+{more}"));
        }
        changes.join(",")
    }
}

fn drew(elements: &[OutputElement], states: &RenderElementStates, scale: Scale<f64>) -> String {
    let shown: Vec<String> = elements
        .iter()
        .filter_map(|element| {
            let how = match states
                .element_render_state(element.id().clone())?
                .presentation_state
            {
                RenderElementPresentationState::Skipped => return None,
                RenderElementPresentationState::ZeroCopy => "direct",
                RenderElementPresentationState::Rendering { reason: None } => "drawn",
                RenderElementPresentationState::Rendering {
                    reason: Some(RenderingReason::FormatUnsupported),
                } => "format",
                RenderElementPresentationState::Rendering {
                    reason: Some(RenderingReason::ScanoutFailed),
                } => "failed",
            };
            let geometry = element.geometry(scale);
            let opaque = element
                .opaque_regions(scale)
                .iter()
                .any(|region| region.contains_rect(geometry));
            Some(format!(
                "{}:{how}{}",
                kind(element),
                if opaque { ":opaque" } else { "" }
            ))
        })
        .collect();
    shown.join(",")
}

fn kind(element: &OutputElement) -> &'static str {
    match element {
        OutputElement::Surface(_) => "surface",
        OutputElement::Content(_) => "content",
        OutputElement::Clipped(_) => "clipped",
        OutputElement::Buffer(_) => "buffer",
        OutputElement::Texture(_) => "texture",
        OutputElement::Shape(_) => "shape",
        OutputElement::Card(_) => "card",
        OutputElement::Titlebar(_) => "titlebar",
        OutputElement::Icon(_) => "icon",
        OutputElement::Solid(_) => "solid",
        OutputElement::Glass(_) => "glass",
        OutputElement::Lamp(_) => "lamp",
        OutputElement::Loupe(_) => "loupe",
        OutputElement::Bounded(_) => "bounded",
        OutputElement::TargetedSurface(_) => "surface:targeted",
        OutputElement::TargetedBuffer(_) => "buffer:targeted",
        OutputElement::TargetedTexture(_) => "texture:targeted",
        OutputElement::_GenericCatcher(_) => "other",
    }
}

impl Tty {
    /// Takes the seat, draws with the GPU its displays hang off and reads
    /// its input devices, their events handled on `handle`.
    #[expect(
        unsafe_code,
        reason = "EGL displays are made through Smithay's unsafe constructors"
    )]
    pub fn new(
        handle: &LoopHandle<'static, State>,
        display: &DisplayHandle,
        renderer: RendererKind,
        log: Option<FlipLog>,
    ) -> anyhow::Result<Self> {
        let (mut session, notifier) =
            LibSeatSession::new().map_err(|error| anyhow!("taking the seat: {error}"))?;
        let seat = session.seat();
        let path = gpu_path(&seat)?;
        let udev = UdevBackend::new(&seat).context("watching the seat's devices")?;
        let node =
            DrmNode::from_path(&path).with_context(|| format!("{} is no GPU", path.display()))?;
        info!(gpu = %path.display(), seat, "taking over the displays");

        let fd = session
            .open(
                &path,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            )
            .map_err(|error| anyhow!("opening {}: {error}", path.display()))?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        // Lit displays are kept as they are, so one already showing the mode
        // it is given does not go dark for a modeset.
        let (drm, drm_events) = DrmDevice::new(fd.clone(), false).context("opening the GPU")?;
        // Started away from the terminal in front, as a login screen starts
        // a session, what is shown is another session's, not the console's.
        let console = if session.is_active() {
            console_state(&drm)
        } else {
            Console::default()
        };
        let gbm = GbmDevice::new(fd).context("allocating on the GPU")?;
        let gpu = Gpu::chosen(
            renderer,
            || {
                Gpu::vulkan(
                    node.node_with_type(NodeType::Render)
                        .and_then(Result::ok)
                        .unwrap_or(node),
                )
            },
            || {
                // SAFETY: the display is only used from this thread, with its
                // context.
                let egl =
                    unsafe { EGLDisplay::new(gbm.clone()) }.context("opening the EGL display")?;
                let render_node = EGLDevice::device_for_display(&egl)
                    .ok()
                    .and_then(|device| device.try_get_render_node().ok().flatten())
                    .unwrap_or(node);
                Gpu::gles(&egl, render_node)
            },
        )?;
        let render_formats = gpu.renderer.dmabuf_render_formats();
        // Any client buffer may be put on a plane: smithay knows the device a
        // buffer was drawn on only from linux-dmabuf's set_sampling_device,
        // which Mesa does not send, and Meridian draws and shows on one GPU.
        let outputs = DrmOutputManager::new(
            drm,
            GbmAllocator::new(
                gbm.clone(),
                GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
            ),
            GbmFramebufferExporter::new(gbm.clone(), NodeFilter::All),
            Some(gbm),
            COLOR_FORMATS,
            render_formats,
        );

        let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(
            session.clone().into(),
        );
        libinput
            .udev_assign_seat(&seat)
            .map_err(|()| anyhow!("reading the input devices of {seat}"))?;
        // A context made while the session is away has none of the devices, and
        // a resume only takes them up after a suspend.
        if !session.is_active() {
            libinput.suspend();
        }

        insert(
            handle,
            LibinputInputBackend::new(libinput.clone()),
            |event, (), state| {
                state.tty_input(event);
            },
        )?;
        insert(handle, notifier, |event, (), state| {
            state.tty_session(event);
        })?;
        insert(handle, drm_events, |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => state.tty_shown(crtc, metadata.take()),
            DrmEvent::Error(error) => warn!("the GPU failed: {error}"),
        })?;
        let dev_id = node.dev_id();
        insert(handle, udev, move |event, _, state| {
            if let UdevEvent::Changed { device_id } = event
                && device_id == dev_id
            {
                state.tty_scan();
            }
        })?;

        Ok(Self {
            sampled: gpu.dmabuf_feedback(),
            gpu,
            session,
            libinput,
            outputs,
            scanner: DrmScanner::new(),
            screens: Vec::new(),
            leases: Leases::new(display, &node),
            devices: Vec::new(),
            console,
            warmth: f64::from(night_light::NEUTRAL),
            sdr_white: SDR_WHITE,
            held: None,
            log,
        })
    }

    /// Shows every display at a warmth, through its gamma ramp, but those
    /// an app set the ramps of.
    pub fn set_warmth(&mut self, kelvin: f64) {
        self.warmth = kelvin;
        if !self.session.is_active() {
            return;
        }
        for screen in &self.screens {
            shade(self.outputs.device(), screen, kelvin);
        }
    }

    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.output == *output)?;
        let size = self
            .outputs
            .device()
            .get_crtc(screen.crtc)
            .ok()?
            .gamma_length();
        (size > 0).then_some(size as usize)
    }

    /// Shows a display through an app's gamma ramps, or with none at the
    /// night light's warmth again. Refused in HDR, whose LUT makes the
    /// signal.
    pub fn set_gamma(&mut self, output: &Output, ramps: Option<Ramps>) -> bool {
        let Some(screen) = self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
        else {
            return false;
        };
        if ramps.is_some() && screen.hdr_on() {
            return false;
        }
        screen.gamma = ramps;
        !self.session.is_active() || shade(self.outputs.device(), screen, self.warmth)
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(error) = self.session.change_vt(vt) {
            warn!("cannot switch to virtual terminal {vt}: {error}");
        }
    }

    pub fn configure_devices(&mut self, input: &Input) {
        for device in &mut self.devices {
            configure(device, input);
        }
    }

    pub fn update_leds(&mut self, leds: LedState) {
        for device in &mut self.devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(leds.into());
            }
        }
    }

    /// Shows a mode the display lists.
    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        let screen = self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let drm_mode = screen
            .modes
            .iter()
            .copied()
            .find(|&listed| Mode::from(listed) == mode)
            .ok_or_else(|| anyhow!("{} does not list that mode", output.name()))?;
        screen
            .drm
            .use_mode(
                drm_mode,
                &mut self.gpu.renderer,
                &DrmOutputRenderElements::<GpuRenderer, OutputElement>::default(),
            )
            .map_err(|error| anyhow!("{error}"))?;
        screen.forget_queued();
        Ok(())
    }

    /// Whether every connector showing an output lets its refresh rate
    /// follow what is drawn.
    pub fn has_variable_refresh_rate(&self, output: &Output) -> bool {
        self.screens
            .iter()
            .find(|screen| screen.output == *output)
            .is_some_and(|screen| {
                screen.drm.with_compositor(|compositor| {
                    let connectors: Vec<connector::Handle> =
                        compositor.current_connectors().into_iter().collect();
                    !connectors.is_empty()
                        && connectors.into_iter().all(|connector| {
                            matches!(
                                compositor.vrr_supported(connector),
                                Ok(VrrSupport::Supported | VrrSupport::RequiresModeset)
                            )
                        })
                })
            })
    }

    /// Lets an output's refresh rate follow what is drawn from its next
    /// frame on, or not. False when it cannot.
    pub fn use_variable_refresh_rate(&mut self, output: &Output, on: bool) -> bool {
        let Some(screen) = self.screens.iter().find(|screen| screen.output == *output) else {
            return false;
        };
        screen
            .drm
            .with_compositor(|compositor| compositor.use_vrr(on))
            .inspect_err(|error| warn!("{} kept its refresh rate: {error}", output.name()))
            .is_ok()
    }

    /// Whether an output shows 10 bits a color channel; none where it
    /// cannot.
    pub fn ten_bit(&self, output: &Output) -> Option<bool> {
        self.screens
            .iter()
            .find(|screen| screen.output == *output)?
            .ten_bit
    }

    /// Shows 10 bits a color channel on an output, or 8, the link to its
    /// display held to 8 as well.
    pub fn set_ten_bit(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        if !self.session.is_active() {
            return Err(anyhow!("the displays are with another session"));
        }
        let screen = self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        if screen.ten_bit.is_none() {
            return Err(anyhow!("{} cannot show 10 bits a channel", output.name()));
        }
        if !on && screen.hdr_on() {
            return Err(anyhow!("{} shows HDR, which needs 10 bits", output.name()));
        }
        let formats = if on {
            TEN_BIT_FORMATS
        } else {
            EIGHT_BIT_FORMATS
        };
        if !formats.contains(&screen.drm.format()) {
            let rendered = self.gpu.renderer.dmabuf_render_formats();
            let switched = formats.into_iter().any(|code| {
                let modifiers = rendered
                    .iter()
                    .filter(|format| format.code == code)
                    .map(|format| format.modifier);
                screen
                    .drm
                    .with_compositor(|compositor| {
                        compositor.set_format(self.outputs.allocator().clone(), code, modifiers)
                    })
                    .is_ok()
            });
            if !switched {
                return Err(anyhow!(
                    "{} cannot be shown in {} bits a channel",
                    output.name(),
                    if on { 10 } else { 8 }
                ));
            }
        }
        screen.ten_bit = Some(on);
        hold_link(self.outputs.device(), screen, on);
        Ok(())
    }

    pub fn target(&self, output: &Output) -> Target {
        self.screens
            .iter()
            .find(|screen| screen.output == *output)
            .map_or(Target::SDR, |screen| screen.target)
    }

    /// Whether an output shows HDR; none where it cannot.
    pub fn hdr(&self, output: &Output) -> Option<bool> {
        self.screens
            .iter()
            .find(|screen| screen.output == *output)?
            .hdr
            .as_ref()
            .map(|hdr| hdr.on)
    }

    /// The peak an output in HDR is drawn up to, in cd/m², the one it is
    /// drawn up to without one set, and whether its EDID gives that; none
    /// where it cannot show HDR.
    pub fn hdr_peak(&self, output: &Output) -> Option<(f64, f64, bool)> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.output == *output)?;
        let hdr = screen.hdr.as_ref()?;
        Some((hdr.levels().1, hdr.info.peak, hdr.info.peak_said))
    }

    /// How much of its light an output in HDR shows, from 0 to 1; none
    /// where it cannot show HDR.
    pub fn picture_brightness(&self, output: &Output) -> Option<f64> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.output == *output)?;
        Some(screen.hdr.as_ref()?.picture)
    }

    /// Dims the picture of an output in HDR to `level` of its light.
    pub fn set_picture_brightness(&mut self, output: &Output, level: f64) -> anyhow::Result<()> {
        let active = self.session.is_active();
        let device = self.outputs.device();
        let screen = self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let Some(hdr) = &mut screen.hdr else {
            return Err(anyhow!("{} cannot show HDR", output.name()));
        };
        hdr.picture = level.clamp(0.0, 1.0);
        if active && screen.hdr_on() {
            shade(device, screen, self.warmth);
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
        let Some(info) = self.screens[index].hdr.as_ref().map(|hdr| hdr.info) else {
            return Err(anyhow!("{} cannot show HDR", output.name()));
        };
        if on {
            self.set_ten_bit(output, true)?;
        }
        let device = self.outputs.device();
        let screen = &mut self.screens[index];
        for connector in screen.connectors() {
            signal::signal(device, connector, on.then_some(&info))?;
        }
        if let Some(hdr) = &mut screen.hdr {
            hdr.on = on;
        }
        screen.retarget(self.sdr_white);
        shade(device, screen, self.warmth);
        Ok(())
    }

    /// Where SDR white sits on the outputs in HDR, in cd/m², and the peak
    /// each is drawn up to in place of its EDID's, as `peak` has it.
    pub fn set_hdr_levels(&mut self, sdr_white: f64, peak: impl Fn(&Output) -> Option<f64>) {
        self.sdr_white = sdr_white;
        let active = self.session.is_active();
        for screen in &mut self.screens {
            let wanted = peak(&screen.output);
            let Some(hdr) = &mut screen.hdr else {
                continue;
            };
            let changed = hdr.peak != wanted;
            hdr.peak = wanted;
            let target = screen.target;
            screen.retarget(sdr_white);
            if active && (changed || target != screen.target) && screen.hdr_on() {
                shade(self.outputs.device(), screen, self.warmth);
            }
        }
    }

    /// Flips a display at its next frame even if nothing in it changed:
    /// smithay applies a VRR change with the next flip only.
    pub fn flip_next_frame(&mut self, output: &Output) {
        if !self.session.is_active() {
            return;
        }
        if let Some(screen) = self.screens.iter().find(|screen| screen.output == *output)
            && let Err(error) = screen.drm.with_compositor(DrmCompositor::reset_state)
        {
            warn!("{} cannot be flipped: {error}", output.name());
        }
    }

    pub fn showing(&self) -> bool {
        self.session.is_active()
    }

    pub fn awaits_frame(&self) -> bool {
        self.session.is_active() && self.screens.iter().any(|screen| screen.queued)
    }

    /// When a frame drawn on an output at `now` would be shown, how the
    /// display refreshes, and the sequence that refresh would have.
    pub fn next_refresh(&self, output: &Output, now: Instant) -> Option<(Instant, Refresh, u64)> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.output == *output)?;
        let refresh = screen.refresh();
        let period = refresh_period(output).unwrap_or(FRAME);
        let variable = matches!(refresh, Refresh::Variable(_));
        let at = shown_at(now, screen.refreshed, period, variable);
        let sequence = screen
            .sequence
            .map_or(0, |last| sequence_at(last, screen.refreshed, at, period));
        Some((at, refresh, sequence))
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

    /// Whether a frame drawn now could be queued on some display.
    pub fn takes_frame(&self) -> bool {
        !self.session.is_active()
            || self.screens.is_empty()
            || self.screens.iter().any(|screen| !screen.queued)
    }

    /// When the next frame is to be drawn: at the earliest deadline of the
    /// lit displays free to take one, else of those waiting to show one.
    /// `draw` is the longest a frame took to draw lately, if one was drawn.
    pub fn frame_due(&self, now: Instant, draw: Option<Duration>) -> Option<Instant> {
        if !self.session.is_active() {
            return None;
        }
        let lit = || self.screens.iter().filter(|screen| !screen.dark);
        let due = |screen: &Screen| {
            let period = refresh_period(&screen.output).unwrap_or(FRAME);
            let variable = screen
                .drm
                .with_compositor(|compositor| compositor.vrr_enabled());
            deadline(
                now,
                screen.refreshed,
                screen.drawn_for,
                period,
                lead(draw, period),
                variable,
                screen.queued,
            )
        };
        lit()
            .filter(|screen| !screen.queued)
            .map(due)
            .min()
            .or_else(|| lit().map(due).min())
    }

    /// When a display holding what changed for a game's next frame shows it
    /// anyway, if one does.
    pub fn take_held(&mut self) -> Option<Instant> {
        self.held.take()
    }

    /// The buffers a window covering an output is best handed over in, and
    /// those for every other surface.
    pub fn dmabuf_feedback(&self, output: &Output) -> Option<(&DmabufFeedback, &DmabufFeedback)> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.output == *output)?;
        Some((screen.scanout.as_ref()?, self.sampled.as_ref()?))
    }

    pub fn syncobj_device(&self) -> DrmDeviceFd {
        self.outputs.device().device_fd().clone()
    }

    /// Whether a frame waits for an output's display to show it.
    pub fn awaits_frame_on(&self, output: &Output) -> bool {
        self.screens
            .iter()
            .any(|screen| screen.output == *output && screen.queued)
    }

    /// Keeps what clients asked to hear of the frame queued on an output,
    /// to tell them once the display shows it; gives it back when none is.
    pub fn hold_feedback(
        &mut self,
        output: &Output,
        feedback: OutputPresentationFeedback,
    ) -> Option<OutputPresentationFeedback> {
        match self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output && screen.queued)
        {
            Some(screen) => {
                screen.feedback = Some(feedback);
                None
            }
            None => Some(feedback),
        }
    }

    pub fn element_states(&self, output: &Output) -> Option<&RenderElementStates> {
        self.screens
            .iter()
            .find(|screen| screen.output == *output)
            .map(|screen| &screen.states)
    }

    pub fn capture(&mut self, output: &Output, capture: Capture) {
        match self
            .screens
            .iter_mut()
            .find(|screen| screen.output == *output)
        {
            Some(screen) => screen.captures.push(capture),
            None => capture.fail("the output is gone"),
        }
    }

    /// Queues a frame on every display that shows what it did and has
    /// shown its last one, and hands out the pictures waiting for a frame.
    /// The outputs whose picture changed.
    #[expect(
        clippy::too_many_lines,
        reason = "each display drawn, held or left dark, and its captures handed out"
    )]
    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        let mut changed = Vec::new();
        let active = self.session.is_active();
        let animating = shell.animating();
        let logging = self.log.is_some();
        for screen in &mut self.screens {
            let shown =
                shell.outputs.contains(&screen.output) && !shell.unlit.contains(&screen.output);
            if !active || !shown {
                for capture in screen.captures.drain(..) {
                    capture.fail("the output is turned off");
                }
                if active && !screen.dark {
                    screen.dark = true;
                    if let Err(error) = screen.drm.with_compositor(DrmCompositor::clear) {
                        warn!("{} did not turn off: {error}", screen.output.name());
                    }
                }
                continue;
            }
            // Its last frame not shown yet, a display draws nothing now: what
            // it would show, glass blurred and all, is only for captures.
            if screen.queued && !screen.dark && screen.captures.is_empty() {
                continue;
            }
            let started = Instant::now();
            let clear: Color32F = screen
                .target
                .color(Color32F::from(shell.desktop.look.wallpaper.primary).components())
                .into();
            let period = refresh_period(&screen.output).unwrap_or(FRAME);
            let following = screen
                .drm
                .with_compositor(|compositor| compositor.vrr_enabled());
            // Drawn as it will be when shown, so motion keeps an even pace
            // however late after a refresh drawing starts.
            let at = shown_at(now, screen.refreshed, period, following);
            let elements = self.gpu.output_elements(
                &screen.output,
                &screen.target,
                shell,
                at,
                true,
                &mut screen.panes,
            );
            if screen.dark {
                screen.dark = false;
                screen.forget_queued();
                screen.drm.reset_buffers();
            }
            let covering = shell.covering_in_front(&screen.output);
            let game = covering.map(|window| (window.id, window.frames));
            let committed = covering.map(|window| window.committed);
            let scale = Scale::from(screen.output.current_scale().fractional_scale());
            let picture = Picture::of(&elements, scale);
            // Meridian's own animations are never held.
            let waits = following && game.is_some() && game == screen.game && !animating;
            // A frame showing what the last did would still flip, to bring the
            // swapchain's older buffer up to date, and under VRR any flip
            // pushes the game's next frame back by up to a refresh.
            let unchanged = waits && picture == screen.picture;
            let held = (waits && !unchanged)
                .then(|| screen.held(now, period, &picture, shell.desktop.full_rate_pointer))
                .flatten();
            let free = !screen.queued;
            if let Some((due, reason)) = held {
                self.held = Some(self.held.map_or(due, |held| held.min(due)));
                screen.hold = Some(reason);
                if let Some(log) = &mut self.log
                    && let Err(error) = log.hold(
                        &screen.output.name(),
                        now,
                        reason,
                        due,
                        committed,
                        &picture.changes(&screen.picture),
                    )
                {
                    warn!("the pacing log stops: {error}");
                    self.log = None;
                }
            } else if free && !unchanged && screen.draw(&mut self.gpu.renderer, &elements, clear) {
                screen.flip = Flip {
                    frame: now,
                    started,
                    ended: Instant::now(),
                    aimed: (!following).then_some(at),
                    held: screen.hold.take(),
                    direct: screen.direct,
                    drew: logging.then(|| drew(&elements, &screen.states, scale)),
                    committed,
                    changes: logging.then(|| picture.changes(&screen.picture)),
                };
                if game.map(|(id, _)| id) != screen.game.map(|(id, _)| id) {
                    screen.rhythm.forget();
                }
                screen.queued_game = game.is_some() && game != screen.game;
                screen.game = game;
                screen.queued_at = now;
                screen.picture = picture;
                changed.push(screen.output.clone());
            }
            if free {
                screen.drawn_for = Some(at);
            }
            self.gpu.hand_out(
                &mut screen.captures,
                &screen.output,
                &screen.target,
                shell,
                at,
                &elements,
                true,
                &mut screen.panes,
            );
        }
        changed
    }
}

fn shown_at(now: Instant, refreshed: Instant, period: Duration, variable: bool) -> Instant {
    let next = refreshed + period;
    if now <= next {
        return next;
    }
    if variable || period.is_zero() {
        return now;
    }
    let periods = (now - refreshed).as_nanos().div_ceil(period.as_nanos());
    u64::try_from(periods * period.as_nanos())
        .map_or(now, |since| refreshed + Duration::from_nanos(since))
}

fn deadline(
    now: Instant,
    refreshed: Instant,
    drawn: Option<Instant>,
    period: Duration,
    lead: Duration,
    variable: bool,
    queued: bool,
) -> Instant {
    let next = drawn.map_or(now, |drawn| (drawn + period).max(now));
    if variable && !queued {
        return next;
    }
    let mut refresh = shown_at(now, refreshed, period, false);
    if queued {
        refresh += period;
    }
    refresh = refresh.max(next);
    if refresh.saturating_duration_since(now) < lead / 2 {
        refresh += period;
    }
    refresh
        .checked_sub(lead)
        .map_or(now, |deadline| deadline.max(now))
}

fn sequence_at(last: u64, refreshed: Instant, at: Instant, period: Duration) -> u64 {
    let since = at.saturating_duration_since(refreshed).as_nanos();
    let period = period.as_nanos().max(1);
    let periods = (since + period / 2) / period;
    last + u64::try_from(periods).unwrap_or(u64::MAX).max(1)
}

fn lead(draw: Option<Duration>, period: Duration) -> Duration {
    draw.map_or(period / 2, |draw| {
        (draw * 3 / 2 + DRAW_MARGIN).max(LEAST_LEAD).min(period / 2)
    })
}

impl Drop for Tty {
    fn drop(&mut self) {
        let active = self.session.is_active();
        if active {
            // The console is handed the displays in SDR.
            let console = !self.console.values.is_empty();
            for screen in &self.screens {
                if console {
                    warm(
                        self.outputs.device(),
                        screen.crtc,
                        f64::from(night_light::NEUTRAL),
                    );
                } else {
                    screen.let_go(self.outputs.device());
                }
            }
        }
        // Away, the frames shown may still be ours, whoever has the displays
        // not having shown one of theirs yet.
        if !(active && self.hand_back_to_console()) {
            self.leave_frames_shown();
        }
        // Keeps the displays and the device from undoing that as they go.
        self.outputs.pause();
    }
}

impl Tty {
    fn hand_back_to_console(&self) -> bool {
        if self.console.values.is_empty() {
            return false;
        }
        let device = self.outputs.device();
        let mut request = AtomicModeReq::new();
        for &(object, property, value) in &self.console.values {
            request.add_raw_property(object, property, value);
        }
        for &(crtc, property, mode) in &self.console.modes {
            match mode.map(|mode| device.create_property_blob(&mode)) {
                Some(Ok(blob)) => request.add_property(crtc, property, blob),
                Some(Err(error)) => warn!("no mode for the console's {crtc:?}: {error}"),
                None => request.add_raw_property(crtc.into(), property, 0),
            }
        }
        match device.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request) {
            Ok(()) => true,
            Err(error) => {
                warn!("the console did not get the displays back: {error}");
                false
            }
        }
    }

    #[expect(unsafe_code, reason = "the framebuffers are closed by ioctl")]
    fn leave_frames_shown(&mut self) {
        let device = self.outputs.device();
        for screen in &self.screens {
            let Some(shown) = device
                .get_crtc(screen.crtc)
                .ok()
                .and_then(|info| info.framebuffer())
            else {
                continue;
            };
            let mut closing = [u32::from(shown), 0];
            // SAFETY: CLOSEFB reads a `struct drm_mode_closefb`, two u32s,
            // from `closing`, on a descriptor open for the device.
            let closed =
                unsafe { libc::ioctl(device.as_fd().as_raw_fd(), CLOSEFB, &raw mut closing) };
            let error = std::io::Error::last_os_error();
            // ENOENT: someone else's frame is shown there.
            if closed < 0 && error.raw_os_error() != Some(libc::ENOENT) {
                warn!("the frame on {} goes: {error}", screen.output.name());
            }
        }
        std::mem::forget(std::mem::take(&mut self.screens));
    }
}

impl Screen {
    fn held(
        &self,
        now: Instant,
        period: Duration,
        picture: &Picture,
        full_rate_pointer: bool,
    ) -> Option<(Instant, &'static str)> {
        if picture.rest == self.picture.rest && picture.pointer != self.picture.pointer {
            if full_rate_pointer {
                return None;
            }
            self.rhythm
                .pointer_held(now, self.refreshed, period, self.longest)
                .map(|due| (due, "pointer"))
        } else if self.rhythm.steady(now) {
            Some(self.queued_at + GAME_HOLD)
                .filter(|&due| now < due)
                .map(|due| (due, "game"))
        } else {
            None
        }
    }

    fn refresh(&self) -> Refresh {
        let period = refresh_period(&self.output).unwrap_or(FRAME);
        if self
            .drm
            .with_compositor(|compositor| compositor.vrr_enabled())
        {
            Refresh::Variable(period)
        } else {
            Refresh::fixed(period)
        }
    }

    fn forget_queued(&mut self) {
        self.queued = false;
        self.queued_game = false;
        self.feedback = None;
    }

    fn draw(
        &mut self,
        renderer: &mut GpuRenderer,
        elements: &[OutputElement],
        clear: Color32F,
    ) -> bool {
        // Overlay planes left out: a window going on and off one as what
        // covers it changes flickers on some drivers, cursor and all. Any
        // format the primary plane takes, as games drawing opaque hand over
        // XRGB buffers, never the ARGB ones composited into.
        // In HDR nothing is shown as a client drew it: it is converted as it
        // is drawn, and the CRTC's LUT takes what is drawn as gamma 2.2.
        let flags = if self.target.sdr.is_some() {
            FrameFlags::empty()
        } else {
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
        };
        let drawn = match self.drm.render_frame(renderer, elements, clear, flags) {
            Ok(frame) => {
                if frame.needs_sync()
                    && let PrimaryPlaneElement::Swapchain(element) = &frame.primary_element
                {
                    let _ = element.sync.wait();
                }
                let drawn = !frame.is_empty;
                self.direct = matches!(frame.primary_element, PrimaryPlaneElement::Element(_));
                self.states = frame.states;
                drawn
            }
            Err(error) => {
                warn!("{} could not be drawn: {error}", self.output.name());
                return false;
            }
        };
        if drawn {
            match self.drm.queue_frame(()) {
                Ok(()) => self.queued = true,
                Err(error) => warn!("{} did not take its frame: {error}", self.output.name()),
            }
        }
        drawn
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

    pub(crate) fn tty_scan(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        let events = match tty.scanner.scan_connectors(tty.outputs.device()) {
            Ok(events) => events,
            Err(error) => {
                warn!("cannot list the displays: {error}");
                return;
            }
        };
        let mut plugged = Vec::new();
        let mut unplugged = Vec::new();
        for event in events {
            match event {
                DrmScanEvent::Connected {
                    connector,
                    crtc: Some(crtc),
                } => plugged.extend(tty.connect(&connector, crtc)),
                DrmScanEvent::Disconnected {
                    connector,
                    crtc: Some(crtc),
                } => {
                    tty.withdraw(connector.handle());
                    unplugged.extend(tty.disconnect(crtc));
                }
                _ => {}
            }
        }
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

    fn tty_input(&mut self, mut event: InputEvent<LibinputInputBackend>) {
        let input = self.shell.desktop.input.clone();
        let leds = self
            .seat
            .get_keyboard()
            .map(|keyboard| keyboard.led_state());
        if let Some(tty) = self.tty() {
            match &mut event {
                InputEvent::DeviceAdded { device } => {
                    configure(device, &input);
                    if let Some(leds) = leds
                        && device.has_capability(DeviceCapability::Keyboard)
                    {
                        device.led_update(leds.into());
                    }
                    tty.devices.push(device.clone());
                }
                InputEvent::DeviceRemoved { device } => {
                    tty.devices.retain(|known| known != device);
                }
                _ => {}
            }
        }
        match &event {
            InputEvent::DeviceAdded { device } => {
                let id = smithay::backend::input::Device::id(device);
                if device.keyboard_has_key(KEY_A_CODE) == Ok(true) {
                    self.letter_keyboard(&id, true);
                }
                if device.switch_has_switch(LibinputSwitch::TabletMode) == Ok(true) {
                    self.tablet_switch_present(&id, true);
                }
                // Only touchscreens and tablets on a display are calibrated.
                if device.has_capability(DeviceCapability::TabletTool)
                    && device.config_calibration_has_matrix()
                {
                    self.display_pens.insert(id);
                }
            }
            InputEvent::DeviceRemoved { device } => {
                let id = smithay::backend::input::Device::id(device);
                self.letter_keyboard(&id, false);
                self.tablet_switch_present(&id, false);
                self.display_pens.remove(&id);
            }
            _ => {}
        }
        self.process_input(event);
    }

    fn tty_session(&mut self, event: SessionEvent) {
        let Some(tty) = self.tty() else {
            return;
        };
        match event {
            SessionEvent::PauseSession => {
                info!("the session is paused");
                tty.libinput.suspend();
                tty.hold_leases(true);
                // Whoever has the displays next finds them as they are.
                for screen in &tty.screens {
                    screen.let_go(tty.outputs.device());
                }
                tty.outputs.pause();
            }
            SessionEvent::ActivateSession => {
                info!("the session is back");
                draw_first(tty.outputs.device());
                if tty.libinput.resume().is_err() {
                    warn!("the input devices did not come back");
                }
                if let Err(error) = tty.outputs.lock().activate(false) {
                    warn!("the displays did not come back: {error}");
                }
                for screen in &mut tty.screens {
                    screen.forget_queued();
                    screen.drm.reset_buffers();
                    screen.adopt(tty.outputs.device(), tty.sdr_white, Some(tty.warmth));
                }
                tty.hold_leases(false);
                self.tty_scan();
                self.tty_take_up_undriven();
                self.curtain_returning();
                // Another session may have left the link otherwise, and one
                // started away from the front could not set it.
                self.restore_ten_bit();
                self.restore_hdr();
            }
        }
    }

    fn tty_take_up_undriven(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        let undriven: Vec<(connector::Info, crtc::Handle)> = tty
            .scanner
            .crtcs()
            .filter(|&(_, crtc)| !tty.screens.iter().any(|screen| screen.crtc == crtc))
            .map(|(connector, crtc)| (connector.clone(), crtc))
            .collect();
        let plugged: Vec<Output> = undriven
            .iter()
            .filter_map(|(connector, crtc)| tty.connect(connector, *crtc))
            .collect();
        for output in &plugged {
            self.output_plugged(output);
        }
        if !plugged.is_empty() {
            self.follow_hdr_levels();
            self.restore_ten_bit();
            self.restore_layout();
        }
    }

    fn tty_shown(&mut self, crtc: crtc::Handle, flip: Option<DrmEventMetadata>) {
        let Some(tty) = self.tty() else {
            return;
        };
        let mut shown = None;
        if let Some(screen) = tty.screens.iter_mut().find(|screen| screen.crtc == crtc) {
            if let Err(error) = screen.drm.frame_submitted() {
                warn!("{} did not show its frame: {error}", screen.output.name());
            }
            screen.queued = false;
            let now = Instant::now();
            screen.refreshed = match flip.map(|flip| flip.time) {
                Some(DrmEventTime::Monotonic(time)) => now
                    .checked_sub(
                        Duration::from(Clock::<Monotonic>::new().now()).saturating_sub(time),
                    )
                    .unwrap_or(now),
                _ => now,
            };
            screen.sequence = flip.map(|flip| u64::from(flip.sequence));
            let period = refresh_period(&screen.output).unwrap_or(FRAME);
            let late = screen
                .flip
                .aimed
                .is_some_and(|aimed| screen.refreshed > aimed + period / 2);
            let game = std::mem::take(&mut screen.queued_game);
            if game {
                screen.rhythm.shown(screen.refreshed);
            }
            if let Some(log) = &mut tty.log
                && let Err(error) = log.write(
                    &screen.output.name(),
                    screen.refreshed,
                    flip.map(|flip| flip.sequence),
                    &screen.flip,
                    game,
                    late,
                )
            {
                warn!("the pacing log stops: {error}");
                tty.log = None;
            }
            let refreshed = screen.refreshed;
            if let Some(mut feedback) = screen.feedback.take() {
                let refresh = screen.refresh();
                let (time, flags) = match flip.map(|flip| flip.time) {
                    Some(DrmEventTime::Monotonic(time)) => (
                        Time::<Monotonic>::from(time),
                        Kind::Vsync | Kind::HwClock | Kind::HwCompletion,
                    ),
                    _ => (
                        Clock::<Monotonic>::new().now(),
                        Kind::Vsync | Kind::HwCompletion,
                    ),
                };
                feedback.presented(time, refresh, screen.sequence.unwrap_or(0), flags);
            }
            shown = Some((refreshed, late));
        }
        if let Some((refreshed, late)) = shown {
            self.shell.performance.shown(refreshed, late);
        }
        if self.frame_queued() {
            self.queue_frame();
        }
    }
}

impl Tty {
    #[expect(
        clippy::too_many_lines,
        reason = "a display's output, its driving, depth and signal, set up in turn"
    )]
    fn connect(&mut self, connector: &connector::Info, crtc: crtc::Handle) -> Option<Output> {
        let name = format!(
            "{}-{}",
            connector.interface().as_str(),
            connector.interface_id()
        );
        let device = self.outputs.device();
        if non_desktop(device, connector.handle()) {
            self.offer(connector, name);
            return None;
        }
        let modes = connector.modes().to_vec();
        let shown = shown_mode(device, connector, crtc);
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
        let (make, product, serial) = display_info::for_connector(device, connector.handle())
            .map(|info| (info.make(), info.model(), info.serial()))
            .unwrap_or_default();
        let named = |text: Option<String>| text.unwrap_or_else(|| "Unknown".to_owned());
        let (width, height) = connector.size().unwrap_or((0, 0));
        let output = Output::new(
            name,
            PhysicalProperties {
                size: (width.cast_signed(), height.cast_signed()).into(),
                subpixel: connector.subpixel().into(),
                make: named(make),
                model: named(product),
                serial_number: named(serial),
            },
        );
        for &mode in &modes {
            output.add_mode(mode.into());
        }
        output.set_preferred(preferred.into());
        output.change_current_state(Some(initial.into()), Some(Transform::Normal), None, None);
        let planes = device.planes(&crtc).ok();
        if let Some(planes) = &planes {
            clear_planes(device, crtc, planes);
        }
        let drm = self
            .outputs
            .lock()
            .initialize_output::<_, OutputElement>(
                crtc,
                initial,
                &[connector.handle()],
                &output,
                planes,
                &mut self.gpu.renderer,
                &DrmOutputRenderElements::default(),
            )
            .inspect_err(|error| warn!("{} cannot be driven: {error}", output.name()))
            .ok()?;
        let device = self.outputs.device();
        let ten_bit = (takes_ten_bits(device, connector.handle())
            && TEN_BIT_FORMATS.contains(&drm.format()))
        .then_some(true);
        let hdr = ten_bit.and_then(|_| ScreenHdr::of(device, connector.handle()));
        let scanout = self.scanout_feedback(&drm);
        let mut screen = Screen {
            output: output.clone(),
            crtc,
            modes,
            drm,
            queued: false,
            feedback: None,
            states: RenderElementStates::default(),
            scanout,
            dark: false,
            gamma: None,
            ten_bit,
            hdr,
            target: Target::SDR,
            captures: Vec::new(),
            panes: Panes::default(),
            game: None,
            queued_at: Instant::now(),
            flip: Flip::new(Instant::now()),
            hold: None,
            direct: false,
            queued_game: false,
            picture: Picture::default(),
            drawn_for: None,
            refreshed: Instant::now(),
            sequence: None,
            rhythm: Rhythm::default(),
            longest: longest_wait(self.outputs.device(), connector.handle()),
        };
        let warmth = self.session.is_active().then_some(self.warmth);
        screen.adopt(self.outputs.device(), self.sdr_white, warmth);
        self.screens.push(screen);
        Some(output)
    }

    fn scanout_feedback(
        &self,
        drm: &DrmOutput<Allocator, Exporter, (), DrmDeviceFd>,
    ) -> Option<DmabufFeedback> {
        let display = self.outputs.device().device_fd().dev_id().ok()?;
        let plane =
            drm.with_compositor(|compositor| compositor.surface().plane_info().formats.clone());
        self.gpu.scanout_feedback(display, &plane)
    }

    fn disconnect(&mut self, crtc: crtc::Handle) -> Option<Output> {
        let index = self.screens.iter().position(|screen| screen.crtc == crtc)?;
        let screen = self.screens.remove(index);
        for capture in screen.captures {
            capture.fail("the output is gone");
        }
        Some(screen.output)
    }
}

fn gpu_path(seat: &str) -> anyhow::Result<PathBuf> {
    if let Some(path) = primary_gpu(seat).context("looking for the seat's GPU")? {
        return Ok(path);
    }
    all_gpus(seat)
        .context("looking for the seat's GPUs")?
        .into_iter()
        .find(|path| DrmNode::from_path(path).is_ok_and(|node| node.ty() == NodeType::Primary))
        .ok_or_else(|| anyhow!("the seat {seat} has no GPU"))
}

fn shown_mode(
    device: &DrmDevice,
    connector: &connector::Info,
    crtc: crtc::Handle,
) -> Option<smithay::reexports::drm::control::Mode> {
    let encoder = device.get_encoder(connector.current_encoder()?).ok()?;
    if encoder.crtc() != Some(crtc) {
        return None;
    }
    device.get_crtc(crtc).ok()?.mode()
}

/// One period at the display's lowest VRR rate from its EDID plus 2 Hz of
/// margin, at most 1/30 s.
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method's type is libdisplay-info's, not a dependency of Meridian's own"
)]
fn longest_wait(device: &DrmDevice, connector: connector::Handle) -> Duration {
    let lowest = display_info::for_connector(device, connector).and_then(|info| {
        info.edid()?
            .display_descriptors()
            .iter()
            .find_map(|descriptor| descriptor.range_limits())
            .map(|limits| limits.min_vert_rate_hz)
    });
    let hertz = lowest
        .filter(|&hertz| hertz > 0)
        .map_or(30, |hertz| (hertz + 2).max(30));
    Duration::from_secs(1) / hertz.cast_unsigned()
}

fn shade(device: &DrmDevice, screen: &Screen, kelvin: f64) -> bool {
    if let Some(hdr) = screen.hdr.as_ref().filter(|hdr| hdr.on) {
        let gains = night_light::gains(kelvin).map(|gain| gain * hdr.picture);
        return signal::pq_lut(device, screen.crtc, hdr.levels(), gains)
            .inspect_err(|error| warn!("{} is shown without HDR: {error}", screen.output.name()))
            .is_ok();
    }
    let Some([red, green, blue]) = &screen.gamma else {
        warm(device, screen.crtc, kelvin);
        return true;
    };
    device
        .set_gamma(screen.crtc, red, green, blue)
        .inspect_err(|error| warn!("{:?} kept its colours: {error}", screen.crtc))
        .is_ok()
}

fn warm(device: &DrmDevice, crtc: crtc::Handle, kelvin: f64) {
    let size = match device.get_crtc(crtc) {
        Ok(info) => info.gamma_length() as usize,
        Err(error) => {
            warn!("no gamma ramp for {crtc:?}: {error}");
            return;
        }
    };
    if size == 0 {
        return;
    }
    let [red, green, blue] = night_light::ramps(kelvin, size);
    if let Err(error) = device.set_gamma(crtc, &red, &green, &blue) {
        warn!("{crtc:?} kept its colours: {error}");
    }
}

#[expect(unsafe_code, reason = "the priority is raised by ioctl")]
fn draw_first(device: &DrmDevice) {
    if !device
        .get_driver()
        .is_ok_and(|driver| driver.name() == "amdgpu")
    {
        return;
    }
    let fd = device.as_fd().as_raw_fd();
    let mut sched = [
        PROCESS_PRIORITY_OVERRIDE,
        fd.unsigned_abs(),
        PRIORITY_HIGH,
        0,
    ];
    // SAFETY: AMDGPU_SCHED reads a `struct drm_amdgpu_sched_in`, four 32-bit
    // fields, from `sched`, on a descriptor open for the device.
    let raised = unsafe { libc::ioctl(fd, AMDGPU_SCHED, &raw mut sched) };
    if raised < 0 {
        warn!(
            "drawing waits behind apps on the GPU: {}",
            std::io::Error::last_os_error()
        );
    } else {
        info!("drawing goes ahead of apps on the GPU");
    }
}

fn console_state(device: &DrmDevice) -> Console {
    let Ok(resources) = device.resource_handles() else {
        return Console::default();
    };
    let planes = device.plane_handles().unwrap_or_default();
    let mut console = Console::default();
    let named = |property: property::Handle, names: &[&str]| {
        device
            .get_property(property)
            .is_ok_and(|info| info.name().to_str().is_ok_and(|name| names.contains(&name)))
    };
    let mut take =
        |object: RawResourceHandle, names: &[&str], found: std::io::Result<PropertyValueSet>| {
            let Ok(found) = found else {
                return;
            };
            let (properties, values) = found.as_props_and_values();
            for (&property, &value) in properties.iter().zip(values) {
                if named(property, names) {
                    console.values.push((object, property, value));
                }
            }
        };
    for &connector in resources.connectors() {
        take(
            connector.into(),
            CONNECTOR_STATE,
            device.get_properties(connector),
        );
    }
    for &crtc in resources.crtcs() {
        take(crtc.into(), CRTC_STATE, device.get_properties(crtc));
    }
    for plane in planes {
        take(plane.into(), PLANE_STATE, device.get_properties(plane));
    }
    for &crtc in resources.crtcs() {
        let mode_id = device.get_properties(crtc).ok().and_then(|found| {
            let (properties, _) = found.as_props_and_values();
            properties
                .iter()
                .copied()
                .find(|&property| named(property, &["MODE_ID"]))
        });
        if let Some(mode_id) = mode_id {
            let mode = device.get_crtc(crtc).ok().and_then(|info| info.mode());
            console.modes.push((crtc, mode_id, mode));
        }
    }
    console
}

fn clear_planes(device: &DrmDevice, crtc: crtc::Handle, planes: &Planes) {
    if !device.is_atomic() {
        return;
    }
    let mut request = AtomicModeReq::new();
    for plane in planes.cursor.iter().chain(&planes.overlay) {
        let lit = device
            .get_plane(plane.handle)
            .is_ok_and(|info| info.crtc() == Some(crtc) && info.framebuffer().is_some());
        let Some(found) = lit
            .then(|| device.get_properties(plane.handle).ok())
            .flatten()
        else {
            continue;
        };
        let (properties, _) = found.as_props_and_values();
        for &property in properties {
            let Ok(info) = device.get_property(property) else {
                continue;
            };
            match info.name().to_str() {
                Ok("FB_ID") => {
                    request.add_property(
                        plane.handle,
                        property,
                        property::Value::Framebuffer(None),
                    );
                }
                Ok("CRTC_ID") => {
                    request.add_property(plane.handle, property, property::Value::CRTC(None));
                }
                _ => {}
            }
        }
    }
    if let Err(error) = device.atomic_commit(AtomicCommitFlags::empty(), request) {
        warn!("the planes left lit on {crtc:?} stay: {error}");
    }
}

fn takes_ten_bits(device: &DrmDevice, connector: connector::Handle) -> bool {
    display_info::for_connector(device, connector)
        .and_then(|info| info.edid()?.video_input_digital()?.color_bit_depth)
        .is_some_and(|bits| bits >= 10)
}

fn hold_link(device: &DrmDevice, screen: &Screen, ten_bit: bool) {
    if !device.is_atomic() {
        return;
    }
    let connectors: Vec<connector::Handle> = screen
        .drm
        .with_compositor(|compositor| compositor.current_connectors().into_iter().collect());
    for connector in connectors {
        let Ok(found) = device.get_properties(connector) else {
            continue;
        };
        let max_bpc = found.into_iter().find_map(|(property, value)| {
            let info = device.get_property(property).ok()?;
            (info.name().to_str() == Ok("max bpc")).then_some((property, info, value))
        });
        let Some((property, info, value)) = max_bpc else {
            continue;
        };
        let property::ValueType::UnsignedRange(min, max) = info.value_type() else {
            continue;
        };
        let wanted = if ten_bit { max } else { 8.clamp(min, max) };
        if value == wanted {
            continue;
        }
        let mut request = AtomicModeReq::new();
        request.add_property(connector, property, property::Value::UnsignedRange(wanted));
        if let Err(error) = device.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request) {
            warn!(
                "the link to {} stays at up to {value} bits a channel: {error}",
                screen.output.name()
            );
        }
    }
}

fn non_desktop(device: &DrmDevice, connector: connector::Handle) -> bool {
    let Ok(properties) = device.get_properties(connector) else {
        return false;
    };
    properties.into_iter().any(|(handle, value)| {
        device.get_property(handle).is_ok_and(|info| {
            info.name().to_str() == Ok("non-desktop")
                && info.value_type().convert_value(value).as_boolean() == Some(true)
        })
    })
}

fn insert<S, F>(handle: &LoopHandle<'static, State>, source: S, callback: F) -> anyhow::Result<()>
where
    S: smithay::reexports::calloop::EventSource + 'static,
    F: FnMut(S::Event, &mut S::Metadata, &mut State) -> S::Ret + 'static,
{
    handle
        .insert_source(source, callback)
        .map_err(|error| anyhow!("watching the seat: {}", error.error))?;
    Ok(())
}

fn configure(device: &mut libinput::Device, input: &Input) {
    let touchpad = device.config_tap_finger_count() > 0;
    let (speed, accel, natural_scroll, left_handed) = if touchpad {
        let pad = &input.touchpad;
        (
            pad.speed,
            pad.accel,
            pad.natural_scroll,
            pad.left_handed.unwrap_or(input.mouse.left_handed),
        )
    } else {
        let mouse = &input.mouse;
        (
            mouse.speed,
            mouse.accel,
            mouse.natural_scroll,
            mouse.left_handed,
        )
    };
    // What a device does not offer, it refuses; there is nothing to do then.
    if device.config_accel_is_available() {
        let _ = device.config_accel_set_speed(speed.clamp(-1.0, 1.0));
        let profile = match accel {
            AccelProfile::Flat => Some(LibinputAccel::Flat),
            AccelProfile::Adaptive => Some(LibinputAccel::Adaptive),
            AccelProfile::Default => device.config_accel_default_profile(),
        };
        if let Some(profile) = profile {
            let _ = device.config_accel_set_profile(profile);
        }
    }
    if device.config_scroll_has_natural_scroll() {
        let _ = device.config_scroll_set_natural_scroll_enabled(natural_scroll);
    }
    if device.config_left_handed_is_available() {
        let _ = device.config_left_handed_set(left_handed);
    }
    if !touchpad {
        return;
    }
    let pad = &input.touchpad;
    let _ = device.config_tap_set_enabled(pad.tap_to_click);
    let scrolls = device.config_scroll_methods();
    let scroll = if pad.two_finger_scroll && scrolls.contains(&ScrollMethod::TwoFinger) {
        ScrollMethod::TwoFinger
    } else if pad.edge_scroll && scrolls.contains(&ScrollMethod::Edge) {
        ScrollMethod::Edge
    } else {
        ScrollMethod::NoScroll
    };
    let _ = device.config_scroll_set_method(scroll);
    if device.config_dwt_is_available() {
        let _ = device.config_dwt_set_enabled(pad.disable_while_typing);
    }
    let clicks = device.config_click_methods();
    // libinput's bindings cannot ask for no click method; the device's own
    // stands in for it.
    let click = match pad.click {
        ClickMethod::Areas if clicks.contains(&LibinputClick::ButtonAreas) => {
            Some(LibinputClick::ButtonAreas)
        }
        ClickMethod::Fingers if clicks.contains(&LibinputClick::Clickfinger) => {
            Some(LibinputClick::Clickfinger)
        }
        _ => device.config_click_default_method(),
    };
    if let Some(click) = click {
        let _ = device.config_click_set_method(click);
    }
    let modes = device.config_send_events_modes();
    let mode = match pad.send_events {
        SendEvents::Disabled if modes.contains(SendEventsMode::DISABLED) => {
            SendEventsMode::DISABLED
        }
        SendEvents::DisabledOnExternalMouse
            if modes.contains(SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE) =>
        {
            SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE
        }
        _ => SendEventsMode::ENABLED,
    };
    let _ = device.config_send_events_set_mode(mode);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    /// 144 Hz.
    const PERIOD: Duration = Duration::from_nanos(6_944_444);

    fn mark(id: &Id, kind: &'static str, commit: usize, x: i32) -> Mark {
        let mut counter = CommitCounter::default();
        for _ in 0..commit {
            counter.increment();
        }
        Mark {
            id: id.clone(),
            kind,
            commit: counter,
            geometry: Rectangle::new((x, 0).into(), (10, 10).into()),
            alpha: 1.0f32.to_bits(),
        }
    }

    #[test]
    fn the_log_names_what_changed_between_two_frames() {
        let (game, bar, gone, cursor) = (Id::new(), Id::new(), Id::new(), Id::new());
        let before = Picture {
            pointer: vec![mark(&cursor, "buffer", 0, 0)],
            rest: vec![
                mark(&game, "surface", 1, 0),
                mark(&bar, "glass", 0, 0),
                mark(&gone, "solid", 0, 0),
            ],
        };
        assert_eq!(before.changes(&before), "none");
        let after = Picture {
            pointer: vec![mark(&cursor, "buffer", 0, 5)],
            rest: vec![
                mark(&game, "surface", 2, 0),
                mark(&bar, "glass", 0, 0),
                mark(&Id::new(), "card", 0, 0),
            ],
        };
        assert_eq!(
            after.changes(&before),
            "surface:commit,card:new,solid:gone,buffer:moved"
        );
    }

    #[test]
    fn a_frame_drawn_right_after_a_refresh_is_shown_at_the_next() {
        let refreshed = Instant::now();
        assert_eq!(
            shown_at(refreshed + MS, refreshed, PERIOD, false),
            refreshed + PERIOD
        );
    }

    #[test]
    fn after_a_rest_a_frame_is_shown_at_the_next_refresh_on_the_grid() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD * 10 + 3 * MS;
        assert_eq!(
            shown_at(now, refreshed, PERIOD, false),
            refreshed + PERIOD * 11
        );
        assert_eq!(
            shown_at(refreshed + PERIOD * 10, refreshed, PERIOD, false),
            refreshed + PERIOD * 10
        );
    }

    #[test]
    fn drawing_starts_the_lead_ahead_of_the_next_refresh() {
        let refreshed = Instant::now();
        let due = deadline(
            refreshed + MS,
            refreshed,
            None,
            PERIOD,
            2 * MS,
            false,
            false,
        );
        assert_eq!(due + 2 * MS, refreshed + PERIOD);
    }

    #[test]
    fn after_a_rest_the_deadline_is_on_the_grid() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD * 10 + MS;
        let due = deadline(now, refreshed, None, PERIOD, 2 * MS, false, false);
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 11);
    }

    #[test]
    fn a_deadline_already_passed_draws_now() {
        let refreshed = Instant::now();
        let now = refreshed + 5 * MS;
        assert_eq!(
            deadline(now, refreshed, None, PERIOD, 3 * MS, false, false),
            now
        );
    }

    #[test]
    fn with_under_half_the_lead_left_the_deadline_is_for_the_refresh_after() {
        let refreshed = Instant::now();
        let now = refreshed + 6 * MS;
        let due = deadline(now, refreshed, None, PERIOD, 3 * MS, false, false);
        assert_eq!(due + 3 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn with_a_frame_waiting_the_deadline_is_for_the_refresh_after() {
        let refreshed = Instant::now();
        let now = refreshed + MS;
        let due = deadline(now, refreshed, None, PERIOD, 2 * MS, false, true);
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn under_vrr_there_is_no_lead() {
        let refreshed = Instant::now();
        let now = refreshed + MS;
        assert_eq!(
            deadline(now, refreshed, None, PERIOD, 2 * MS, true, false),
            now
        );
        // The loop sleeps until the frame waiting is shown.
        assert!(deadline(now, refreshed, None, PERIOD, 2 * MS, true, true) > now);
    }

    #[test]
    fn a_refresh_drawn_for_already_is_not_drawn_for_again() {
        let refreshed = Instant::now();
        let drawn = Some(refreshed + PERIOD);
        // Drawn at the deadline, changing nothing, with the lead not over.
        let now = refreshed + 5 * MS;
        let due = deadline(now, refreshed, drawn, PERIOD, 2 * MS, false, false);
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn under_vrr_a_frame_that_changed_nothing_waits_a_period() {
        let refreshed = Instant::now();
        let drawn = refreshed + PERIOD * 3;
        let now = drawn + MS;
        let due = deadline(now, refreshed, Some(drawn), PERIOD, 2 * MS, true, false);
        assert_eq!(due, drawn + PERIOD);
        let later = drawn + PERIOD * 2;
        let due = deadline(later, refreshed, Some(drawn), PERIOD, 2 * MS, true, false);
        assert_eq!(due, later);
    }

    #[test]
    fn the_lead_is_a_draw_and_a_half_and_a_margin_within_bounds() {
        let sixty = Duration::from_micros(16_667);
        assert_eq!(lead(Some(Duration::ZERO), sixty), LEAST_LEAD);
        assert_eq!(lead(Some(2 * MS), sixty), 5 * MS);
        assert_eq!(lead(Some(10 * MS), sixty), sixty / 2);
        // At 144 Hz half a period is barely more than the least lead.
        assert_eq!(lead(Some(MS), PERIOD), PERIOD / 2);
        // Above 166 Hz half a period is less than the least lead.
        let fast = Duration::from_micros(2_778);
        assert_eq!(lead(Some(Duration::ZERO), fast), fast / 2);
        // After a rest the most.
        assert_eq!(lead(None, sixty), sixty / 2);
    }

    #[test]
    fn a_refresh_on_the_grid_counts_on_from_the_last_sequence() {
        let refreshed = Instant::now();
        assert_eq!(sequence_at(700, refreshed, refreshed + PERIOD, PERIOD), 701);
        let at = shown_at(refreshed + PERIOD * 9 + MS, refreshed, PERIOD, false);
        assert_eq!(sequence_at(700, refreshed, at, PERIOD), 710);
        // Under VRR the refresh comes whenever the frame is ready.
        let late = refreshed + PERIOD * 3 / 2;
        assert_eq!(sequence_at(700, refreshed, late, PERIOD), 702);
        assert_eq!(sequence_at(700, refreshed, refreshed + MS, PERIOD), 701);
    }

    #[test]
    fn under_vrr_a_frame_is_shown_as_soon_as_the_display_may_refresh() {
        let refreshed = Instant::now();
        let now = refreshed + 15 * MS;
        assert_eq!(shown_at(now, refreshed, PERIOD, true), now);
        assert_eq!(
            shown_at(refreshed + 2 * MS, refreshed, PERIOD, true),
            refreshed + PERIOD
        );
    }
}
