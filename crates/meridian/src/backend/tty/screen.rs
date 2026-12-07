//! A display driven through a CRTC of its own: the frames drawn for it
//! into a swapchain and queued to its primary plane, the signal it is sent
//! beyond them, and when it showed what.

use std::{
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use meridian_kms::{
    Commit, Connector, Crtc, Device, DmabufPlane, Format, Framebuffer, KmsError, MOD_INVALID,
    MOD_LINEAR, Plane, Request, Swapchain,
    drm::control::{Mode, crtc as drm_crtc, framebuffer},
};
use meridian_vulkan::{self as vulkan, Texture};
use tracing::warn;

use super::{
    super::{
        Pointing,
        flip_log::Flip,
        gpu::{Capture, Frames, Gpu, want_signalled_by},
        rhythm::Rhythm,
        signal::{HdrInfo, OutputMetadata},
    },
    committer::{Committer, CursorFeed, Hold},
    overlay::{OnPlane, Overlay, Promotions, Zpos},
    pacing::{DrawnFor, Grid, direct_lead, fence_deadline, vrr_fence_deadline},
    picture::{Picture, unchanged},
    refresh, yuv,
};
use crate::{
    color::Description,
    dmabuf::{Dmabuf, Feedback, WeakDmabuf},
    geometry::{Buffer, Physical, Point, Rectangle, Size, Transform},
    outputs::{Output, gamma::Ramps},
    presentation::{Presented, Refresh},
    render::{OutputElement, Painted, glass::Panes, target::Target},
    scene::{self, ClientBuffer, Draw, Id, Tracker},
    state::{FRAME, refresh_period},
    window::WindowId,
};

const AR24: u32 = u32::from_le_bytes(*b"AR24");
const XR24: u32 = u32::from_le_bytes(*b"XR24");

/// Under VRR every queued frame starts a refresh, so another client's change
/// waits up to this long for the game's next frame instead of breaking its
/// pace.
const GAME_HOLD: Duration = Duration::from_millis(33);
/// How long after its commit was made a frame may take to show before it
/// is taken as lost.
const LOST_FLIP: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Signal {
    /// The mode it shows; none while it is off.
    pub mode: Option<Mode>,
    /// The entries of its CRTC's LUT; none for none.
    pub lut: Option<Vec<u8>>,
    /// Its connector's `Colorspace`, where it has one.
    pub colorspace: Option<u64>,
    /// The HDR metadata it is sent, none in SDR.
    pub metadata: Option<OutputMetadata>,
    /// The most bits a color channel its link carries.
    pub max_bpc: Option<u64>,
    pub vrr: bool,
}

impl Signal {
    fn modeset_from(&self, before: &Self) -> bool {
        self.mode != before.mode
            || self.colorspace != before.colorspace
            || self.metadata != before.metadata
            || self.max_bpc != before.max_bpc
    }

    fn resets_async_refusal(&self, before: &Self) -> bool {
        self.modeset_from(before) || self.vrr != before.vrr
    }
}

#[derive(Debug)]
pub(super) struct ScreenHdr {
    pub info: HdrInfo,
    /// The peak set in place of the EDID's, in cd/m².
    pub peak: Option<f64>,
    pub on: bool,
    /// How much of its light it shows, from 0 to 1, for a display whose own
    /// brightness cannot be set.
    pub picture: f64,
}

impl ScreenHdr {
    /// Its black and peak, in cd/m².
    pub fn levels(&self) -> (f64, f64) {
        (self.info.black, self.peak.unwrap_or(self.info.peak))
    }
}

pub(super) struct Pending {
    pub at: Instant,
    pub what: String,
    fences: Vec<(&'static str, OwnedFd)>,
    /// The commit's number, which its failure names.
    pub serial: u64,
    primary_only: bool,
    immediate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureAction {
    Transient,
    RefuseAsync,
    RefuseDirect,
    RetryLayout,
}

impl Pending {
    fn failure_action(&self, error: &KmsError) -> FailureAction {
        if is_transient_kms_error(error) {
            return FailureAction::Transient;
        }
        if self.immediate {
            FailureAction::RefuseAsync
        } else if self.primary_only {
            FailureAction::RefuseDirect
        } else {
            FailureAction::RetryLayout
        }
    }

    /// When the last of the fences it waits on signaled, if all did.
    pub fn fenced(&self) -> Option<Instant> {
        self.fences
            .iter()
            .map(|(_, fence)| vulkan::signalled_at(fence.as_fd()))
            .try_fold(None, |last: Option<Instant>, at| Some(last.max(Some(at?))))
            .flatten()
    }

    /// When the frame drawn for it was done, if it carries one and it is.
    pub fn drawn(&self) -> Option<Instant> {
        self.fences
            .iter()
            .find(|(name, _)| *name == "frame")
            .and_then(|(_, fence)| vulkan::signalled_at(fence.as_fd()))
    }

    /// The fences it waits on that have not signaled.
    pub fn unsignalled(&self) -> Vec<&'static str> {
        self.fences
            .iter()
            .filter(|(_, fence)| {
                !vulkan::wait_for(fence.as_fd(), Some(Duration::ZERO)).unwrap_or(false)
            })
            .map(|(name, _)| *name)
            .collect()
    }
}

enum Primary {
    Kept,
    Slot(usize),
    Client(Scanned),
}

enum Queued {
    Kept,
    Swapchain,
    Client(Scanned),
}

struct CachedFb {
    weak: WeakDmabuf,
    framebuffer: Rc<Framebuffer>,
    checked: [bool; 2],
}

#[derive(Debug, Clone, Copy)]
struct LayoutCheck {
    proven: bool,
    failing: bool,
    modeset: bool,
    cursor_changed: bool,
    overlays_changed: bool,
    signal_same: bool,
    immediate_same: bool,
    primary_proven: bool,
}

impl LayoutCheck {
    fn can_skip(self) -> bool {
        self.proven
            && !self.failing
            && !self.modeset
            && !self.cursor_changed
            && !self.overlays_changed
            && self.signal_same
            && self.immediate_same
            && self.primary_proven
    }
}

#[derive(Clone)]
struct Scanned {
    framebuffer: Rc<Framebuffer>,
    held: ClientBuffer,
    src: [u64; 4],
}

impl Scanned {
    fn laid_out_as(&self, other: &Self) -> bool {
        let (this, that) = (&self.held.dmabuf, &other.held.dmabuf);
        self.src == other.src
            && this.size() == that.size()
            && this.format() == that.format()
            && this
                .planes()
                .iter()
                .map(|plane| (plane.offset, plane.stride))
                .eq(that
                    .planes()
                    .iter()
                    .map(|plane| (plane.offset, plane.stride)))
    }
}

/// Formats with no alpha: whose fourth channel, if any, is padding.
const OPAQUE_FOURCCS: [u32; 6] = [
    u32::from_le_bytes(*b"XR24"),
    u32::from_le_bytes(*b"XB24"),
    u32::from_le_bytes(*b"XR30"),
    u32::from_le_bytes(*b"XB30"),
    u32::from_le_bytes(*b"NV12"),
    u32::from_le_bytes(*b"P010"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorShown {
    Unknown,
    Off,
    At(usize, Point<i32, Physical>),
}

/// A frame drawn: when it is shown, and whether the cursor is drawn in it,
/// none when there is none to draw.
#[derive(Debug, Clone, Copy)]
pub struct Drawing {
    pub at: Instant,
    pub cursor: Option<bool>,
}

pub(super) struct Ahead {
    slot: usize,
    target: Texture,
    ended: vulkan::Ended,
    drawing: Drawing,
    transform: Transform,
    /// How it came to be, for the pacing log once it is shown.
    pub flip: Flip,
    /// Covering fullscreen window and frame count recorded with this frame.
    pub game: Option<(WindowId, u64)>,
    /// What clients asked to hear of it.
    pub feedback: Option<Presented>,
}

pub(super) struct CursorPlane {
    pub plane: Plane,
    sizes: Vec<(u32, u32)>,
    checked: bool,
    swapchain: Swapchain,
    targets: Vec<Texture>,
    images: Vec<Vec<OutputElement>>,
    retired: Vec<(Swapchain, Vec<Texture>)>,
    turn: Transform,
    fence: Option<vulkan::Ended>,
}

pub(super) struct Screen {
    pub output: Output,
    pub connector: Connector,
    pub crtc: Crtc,
    /// Its primary plane, which its frames are scanned out from.
    pub plane: Plane,
    /// Other planes whoever had the display before left lit on its CRTC,
    /// such as a login screen's cursor, turned off as it is taken over.
    pub left_lit: Vec<Plane>,
    pub modes: Vec<Mode>,
    commits: Committer,
    swapchain: Option<Swapchain>,
    retired: Option<Swapchain>,
    targets: Vec<Option<Texture>>,
    damage: Tracker<Texture>,
    refused: Vec<Format>,
    proven: bool,
    failing: bool,
    /// The cursor's own plane, where it has one.
    pub cursor: Option<CursorPlane>,
    scanned: Vec<CachedFb>,
    unscannable: Vec<WeakDmabuf>,
    layout_proven: bool,
    checked_immediate: bool,
    primary_queued: Queued,
    direct_shown: Option<Scanned>,
    async_refused: bool,
    /// The frame queued is shown at once, torn, not at the next refresh.
    pub torn: bool,
    /// The overlay planes it has, and how long each window fit for one has
    /// stayed so.
    pub overlays: Vec<Overlay>,
    promotions: Promotions,
    wanted_cursor: CursorShown,
    committed_cursor: CursorShown,
    cursor_commit_at: Option<Instant>,
    feed: Arc<CursorFeed>,
    /// The pointer as the frame at hand is drawn. Where the cursor may lead
    /// the frame, a commit waits until just before its refresh for the
    /// cursor to go where the pointer is by then.
    pub pointing: Pointing,
    pub wanted: Signal,
    committed: Option<Signal>,
    /// Seamless refresh-rate policy for power-saver and opt-in idle step-down.
    pub refresh_policy: refresh::Policy,
    /// A frame is waiting for the display to show it.
    pub queued: bool,
    /// What that frame carries, to tell what held it up if it never shows.
    pub pending: Option<Pending>,
    /// What clients asked to hear of that frame, told once it is shown.
    pub feedback: Option<Presented>,
    /// The frame drawn to follow it.
    pub ahead: Option<Ahead>,
    /// One was to be drawn and nothing had changed: what changes next is
    /// drawn once that frame is shown, for the refresh after it.
    pub ahead_tried: bool,
    /// The buffers a window covering the display is best handed over in:
    /// those its primary plane shows as they are first.
    pub scanout: Option<Feedback>,
    /// Turned off, until a frame is queued again.
    pub dark: bool,
    /// The gamma ramps an app set, shown in place of the night light's.
    pub gamma: Option<Ramps>,
    /// Whether it shows 10 bits a color channel; none where the display or
    /// the GPU cannot.
    pub ten_bit: Option<bool>,
    pub hdr: Option<ScreenHdr>,
    pub target: Target,
    pub captures: Vec<Capture>,
    /// Whether pictures of it are taken frame after frame, and with the
    /// cursor: then its frames are drawn whole, for them to be handed out.
    pub captured: Option<bool>,
    pub frames: Frames,
    pub panes: Panes,
    /// The window covering the display in front as the last frame was
    /// queued, and how many frames it had drawn.
    pub game: Option<(WindowId, u64)>,
    pub queued_at: Instant,
    /// How the last frame queued came to be.
    pub flip: Flip,
    /// When the frame queued last was handed to the GPU, if it was drawn,
    /// and its GPU timeline ticket.
    pub submitted: Option<Instant>,
    pub ticket: Option<u64>,
    /// How many pixels of it each kind of element drew, while the pacing
    /// log is kept.
    pub areas: Option<String>,
    /// The elements that drew the most pixels of it, likewise.
    pub largest: Option<String>,
    /// Why what changed waits for a later frame, while it does.
    pub hold: Option<&'static str>,
    /// New client frames of the covering window carried by the queued flip.
    pub queued_game_commits: u64,
    /// The last frame queued.
    pub picture: Picture,
    /// The refresh the last frame was drawn or held for.
    pub drawn_for: DrawnFor,
    /// When the display last refreshed, on its grid, and the refresh's
    /// sequence where its event said.
    pub refreshed: Instant,
    pub sequence: Option<u64>,
    pub grid: Grid,
    /// When it last showed a frame queued on it, since it was lit.
    pub flipped: Option<Instant>,
    /// When a frame was first asked for since it last took one.
    pub asked: Option<Instant>,
    /// The time frame callbacks on it last carried.
    pub told: Option<Instant>,
    pub rhythm: Rhythm,
    /// The most the pointer waits for the covering window's frame.
    pub longest: Duration,
}

impl Screen {
    pub fn new(
        output: Output,
        (connector, crtc, plane): (Connector, Crtc, Plane),
        left_lit: Vec<Plane>,
        mode: Mode,
        longest: Duration,
        commits: Committer,
    ) -> Self {
        let now = Instant::now();
        Self {
            output,
            modes: connector.modes.clone(),
            commits,
            connector,
            crtc,
            plane,
            left_lit,
            swapchain: None,
            retired: None,
            targets: Vec::new(),
            damage: Tracker::default(),
            refused: Vec::new(),
            proven: false,
            failing: false,
            cursor: None,
            overlays: Vec::new(),
            promotions: Promotions::default(),
            scanned: Vec::new(),
            unscannable: Vec::new(),
            layout_proven: false,
            checked_immediate: false,
            primary_queued: Queued::Kept,
            direct_shown: None,
            async_refused: false,
            torn: false,
            wanted_cursor: CursorShown::Off,
            committed_cursor: CursorShown::Unknown,
            cursor_commit_at: None,
            feed: Arc::default(),
            pointing: Pointing::default(),
            wanted: Signal {
                mode: Some(mode),
                ..Signal::default()
            },
            committed: None,
            refresh_policy: refresh::Policy::new(mode),
            queued: false,
            pending: None,
            feedback: None,
            ahead: None,
            ahead_tried: false,
            scanout: None,
            dark: false,
            gamma: None,
            ten_bit: None,
            hdr: None,
            target: Target::SDR,
            captures: Vec::new(),
            captured: None,
            frames: Frames::default(),
            panes: Panes::default(),
            game: None,
            queued_at: now,
            flip: Flip::new(now),
            submitted: None,
            ticket: None,
            areas: None,
            largest: None,
            hold: None,
            queued_game_commits: 0,
            picture: Picture::default(),
            drawn_for: DrawnFor::default(),
            refreshed: now,
            sequence: None,
            grid: Grid::default(),
            flipped: None,
            asked: None,
            told: None,
            rhythm: Rhythm::default(),
            longest,
        }
    }

    pub fn hdr_on(&self) -> bool {
        self.hdr.as_ref().is_some_and(|hdr| hdr.on)
    }

    /// Whether it shows frames as they are drawn: its refresh rate follows
    /// them, as last committed, or the last was flipped to at once.
    pub fn following(&self) -> bool {
        self.torn || self.committed.as_ref().is_some_and(|signal| signal.vrr)
    }

    /// Active refresh period of the display, reflecting any seamless refresh
    /// cap or step-down without perturbing client `wl_output` mode events.
    pub fn period(&self) -> Duration {
        if let Some(mode) = self.wanted.mode {
            let mhz = refresh::mode_millihertz(mode);
            if mhz > 0 {
                return Duration::from_nanos(1_000_000_000_000 / u64::from(mhz.cast_unsigned()));
            }
        }
        refresh_period(&self.output).unwrap_or(FRAME)
    }

    pub fn refresh(&self) -> Refresh {
        let period = self.period();
        if self.following() {
            Refresh::Variable(period)
        } else {
            Refresh::Fixed(period)
        }
    }

    /// Probes seamless modes once lit and applies the current power-saver /
    /// idle refresh policy. Returns `true` when `wanted.mode` changed.
    pub fn apply_refresh_policy(
        &mut self,
        device: &Device,
        power_saver: bool,
        idle_enabled: bool,
        now: Instant,
    ) -> bool {
        if self.committed.is_none() || self.dark {
            return false;
        }
        if !self.refresh_policy.probed() {
            self.refresh_policy.probe(device, &self.crtc, &self.modes);
        }
        let target = self
            .refresh_policy
            .target_mode(power_saver, idle_enabled, now);
        if self.wanted.mode == Some(target) {
            return false;
        }
        self.wanted.mode = Some(target);
        self.grid.forget();
        true
    }

    /// The fourcc of its frames, once it has a swapchain.
    pub fn fourcc(&self) -> Option<u32> {
        self.swapchain
            .as_ref()
            .map(|swapchain| swapchain.format().fourcc)
    }

    /// What it is drawn in, with SDR white at `sdr_white`.
    pub fn retarget(&mut self, sdr_white: f64) {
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
            self.forget_contents();
        }
    }

    /// What its buffers hold is drawn again in full.
    pub fn forget_contents(&mut self) {
        self.damage.reset();
        self.frames.forget();
        self.ahead = None;
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.forget_ahead();
            swapchain.forget_contents();
        }
    }

    /// Waits a while at most for the commits handed to its thread to be
    /// done.
    pub fn wait_for_commits(&self) {
        self.commits.idle();
    }

    /// The frame queued, if the display never showed it: a while has gone
    /// by since its commit was made with no flip told. Not while the commit
    /// is still being made, as a modeset can take long: a flip told then
    /// would be taken for the frame after it, and every flip after that
    /// for the one after its own.
    pub fn lost(&self, now: Instant) -> Option<&Pending> {
        let pending = self.pending.as_ref().filter(|_| self.queued)?;
        let made = self.commits.made_by(pending.serial)?;
        (now.saturating_duration_since(made) > LOST_FLIP).then_some(pending)
    }

    /// Lets go of the frame queued, which the display will not show.
    pub fn forget_queued(&mut self) {
        self.queued = false;
        self.pending = None;
        self.layout_proven = false;
        self.primary_queued = Queued::Kept;
        for overlay in &mut self.overlays {
            overlay.forget_queued();
        }
        self.queued_game_commits = 0;
        self.feedback = None;
        self.ahead = None;
        self.ahead_tried = false;
        self.feed.take_made();
        self.cursor_commit_at = None;
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.forget_queued();
        }
        if let Some(cursor) = &mut self.cursor {
            cursor.swapchain.forget_queued();
        }
    }

    pub fn commit_failed(&mut self, error: &KmsError) {
        let action = self
            .pending
            .as_ref()
            .map_or(FailureAction::RetryLayout, |pending| {
                pending.failure_action(error)
            });
        match action {
            FailureAction::Transient => {}
            FailureAction::RefuseAsync => self.async_refused = true,
            FailureAction::RefuseDirect => {
                if let Queued::Client(scanned) = &self.primary_queued {
                    self.unscannable.retain(|weak| !weak.is_gone());
                    self.unscannable.push(scanned.held.dmabuf.weak());
                }
            }
            FailureAction::RetryLayout => {
                for overlay in &self.overlays {
                    if let Some(on) = &overlay.wanted {
                        self.promotions.refused(on.id);
                    }
                }
            }
        }
        self.committed = None;
        self.committed_cursor = CursorShown::Unknown;
        self.checked_immediate = false;
        self.torn = false;
        self.failing = true;
        for entry in &mut self.scanned {
            entry.checked = [false; 2];
        }
        self.forget_queued();
    }

    /// Drops every GPU texture, fence, and cached backdrop held for this
    /// display while preserving its KMS swapchains so recovery avoids a modeset.
    pub fn drop_gpu_caches(&mut self) {
        self.commits.idle();
        self.targets.clear();
        self.ahead = None;
        self.ahead_tried = false;
        self.damage.reset();
        self.frames.forget();
        self.panes.clear();
        self.submitted = None;
        self.ticket = None;
        for capture in self.captures.drain(..) {
            capture.fail("the GPU reset");
        }
        if let Some(cursor) = &mut self.cursor {
            cursor.targets.clear();
            cursor.images.iter_mut().for_each(Vec::clear);
            cursor.retired.clear();
            cursor.fence = None;
        }
    }

    /// Re-imports existing KMS swapchain buffers on a recreated `gpu`, or
    /// builds a fresh swapchain when switching to software or when re-import fails.
    pub fn rebind_gpu(
        &mut self,
        device: &Device,
        gpu: &mut Gpu,
        fourccs: &[u32],
        active: bool,
    ) -> anyhow::Result<()> {
        self.rebind_cursor_gpu(gpu);
        if gpu.node().is_some()
            && let Some(swapchain) = &self.swapchain
            && !swapchain.is_in_memory()
            && let Ok(targets) = import_all(gpu, swapchain)
        {
            self.targets = targets;
            self.damage.reset();
            self.frames.forget();
            return Ok(());
        }
        if self.wanted.mode.is_none() {
            return Ok(());
        }
        self.refused.clear();
        self.make_swapchain(device, gpu, fourccs, active)
    }

    fn rebind_cursor_gpu(&mut self, gpu: &mut Gpu) {
        let Some(cursor) = &mut self.cursor else {
            return;
        };
        if gpu.node().is_none() {
            self.cursor = None;
            self.wanted_cursor = CursorShown::Off;
            self.committed_cursor = CursorShown::Unknown;
            return;
        }
        match import_all(gpu, &cursor.swapchain) {
            Ok(targets) => {
                cursor.targets = targets.into_iter().flatten().collect();
                cursor.images.iter_mut().for_each(Vec::clear);
            }
            Err(error) => {
                warn!(
                    "the cursor on {} is drawn with the rest after GPU reset: {error:#}",
                    self.output.name()
                );
                self.cursor = None;
                self.wanted_cursor = CursorShown::Off;
                self.committed_cursor = CursorShown::Unknown;
            }
        }
    }

    /// Another session had the display: what is committed and shown is not
    /// known, and set again in full with the next frame.
    pub fn taken_back(&mut self) {
        self.forget_queued();
        self.direct_shown = None;
        for overlay in &mut self.overlays {
            overlay.taken_back();
        }
        self.committed = None;
        self.committed_cursor = CursorShown::Unknown;
        self.async_refused = false;
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.released();
        }
    }

    /// Takes up what `objects`, read as the session came back, say of its
    /// connector and of the planes another session left lit on its CRTC.
    pub fn read_again(&mut self, objects: &meridian_kms::Objects) {
        if let Some(connector) = objects
            .connectors
            .iter()
            .find(|connector| connector.handle == self.connector.handle)
        {
            self.connector.props = connector.props.clone();
        }
        self.left_lit = objects
            .planes
            .iter()
            .filter(|plane| {
                plane.handle != self.plane.handle
                    && plane.crtc == Some(self.crtc.handle)
                    && plane.framebuffer.is_some()
            })
            .cloned()
            .collect();
    }

    /// The display showed the frame queued.
    pub fn shown(&mut self) {
        self.queued = false;
        self.pending = None;
        self.ahead_tried = false;
        match std::mem::replace(&mut self.primary_queued, Queued::Kept) {
            Queued::Kept => {}
            Queued::Swapchain => self.direct_shown = None,
            Queued::Client(scanned) => self.direct_shown = Some(scanned),
        }
        for overlay in &mut self.overlays {
            overlay.shown();
        }
        // Buffers their clients let go of free their memory once off the
        // display.
        self.scanned.retain(|entry| !entry.weak.is_gone());
        let Some(swapchain) = &mut self.swapchain else {
            return;
        };
        swapchain.shown();
        if let Some(cursor) = &mut self.cursor {
            cursor.swapchain.shown();
            if cursor.swapchain.shown_framebuffer().is_some() {
                cursor.retired.clear();
            }
        }
        // The frame shown may be the last of a swapchain replaced since.
        if swapchain.shown_framebuffer().is_some() {
            self.retired = None;
        }
    }

    /// Makes the swapchain its frames are drawn into, at the mode wanted, in
    /// the first of `fourccs` that the plane shows, the GPU draws into, and,
    /// while the card is Meridian's to ask, the card takes in a commit.
    ///
    /// # Errors
    /// When no format of them gives buffers that can be drawn and shown.
    pub fn make_swapchain(
        &mut self,
        device: &Device,
        gpu: &mut Gpu,
        fourccs: &[u32],
        ask: bool,
    ) -> anyhow::Result<()> {
        let mode = self
            .wanted
            .mode
            .ok_or_else(|| anyhow::anyhow!("{} is off", self.output.name()))?;
        let (width, height) = mode.size();
        let size = (u32::from(width), u32::from(height));
        if gpu.node().is_none() {
            return self.make_memory_swapchain(device, gpu, size, ask);
        }
        let drawn = gpu.render_formats();
        let mut last = None;
        for &fourcc in fourccs {
            let shared: Vec<u64> = self
                .plane
                .formats
                .iter()
                .filter(|format| {
                    format.fourcc == fourcc
                        && format.modifier != MOD_INVALID
                        && !self.refused.contains(format)
                        && renders(&drawn, **format)
                })
                .map(|format| format.modifier)
                .collect();
            let implicit = Format {
                fourcc,
                modifier: MOD_INVALID,
            };
            let tries = [
                (!shared.is_empty()).then_some(Some(shared.as_slice())),
                (self.plane.takes(implicit) && !self.refused.contains(&implicit)).then_some(None),
            ];
            for modifiers in tries.into_iter().flatten() {
                let swapchain = match Swapchain::new(device, size, fourcc, modifiers) {
                    Ok(swapchain) => swapchain,
                    Err(error) => {
                        last = Some(anyhow::Error::new(error));
                        continue;
                    }
                };
                let targets = match import_all(gpu, &swapchain) {
                    Ok(targets) => targets,
                    Err(error) => {
                        self.refused.push(swapchain.format());
                        last = Some(error);
                        continue;
                    }
                };
                if ask && !self.takes(device, &swapchain) {
                    self.refused.push(swapchain.format());
                    last = Some(anyhow::anyhow!(
                        "the card would not show {:?}",
                        swapchain.format()
                    ));
                    continue;
                }
                self.retired = self.swapchain.replace(swapchain).or(self.retired.take());
                self.ahead = None;
                self.targets = targets;
                self.frames.forget();
                self.damage.reset();
                self.proven = false;
                self.layout_proven = false;
                return Ok(());
            }
        }
        Err(last.unwrap_or_else(|| {
            anyhow::anyhow!("{} has no format to be shown in", self.output.name())
        }))
    }

    fn make_memory_swapchain(
        &mut self,
        device: &Device,
        gpu: &mut Gpu,
        size: (u32, u32),
        ask: bool,
    ) -> anyhow::Result<()> {
        let swapchain = Swapchain::in_memory(device, size)?;
        if ask && !self.takes(device, &swapchain) {
            anyhow::bail!("the card would not show buffers in memory");
        }
        let targets = (0..swapchain.len())
            .map(|_| {
                gpu.renderer
                    .create_texture(XR24, size, "display drawn in software")
                    .map(Some)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.retired = self.swapchain.replace(swapchain).or(self.retired.take());
        self.ahead = None;
        self.targets = targets;
        self.frames.forget();
        self.damage.reset();
        self.proven = false;
        self.layout_proven = false;
        Ok(())
    }

    fn takes(&self, device: &Device, swapchain: &Swapchain) -> bool {
        let mut request = Request::new();
        let (width, height) = swapchain.size();
        let first = (
            swapchain.slot(0).framebuffer(),
            [0, 0, u64::from(width) << 16, u64::from(height) << 16],
        );
        let Ok(_blobs) = self.build(&mut request, device, Some(first), None, None) else {
            return false;
        };
        device.test(
            &request,
            Commit {
                modeset: true,
                ..Commit::default()
            },
        )
    }

    /// Keeps the frame just queued for pictures of the output; where
    /// overlays show on planes of their own it is not all the display
    /// shows, so only what changed is counted.
    fn keep_frame(
        &mut self,
        target: &Texture,
        drawing: Drawing,
        from_client: bool,
        transform: Transform,
    ) {
        // Shown again in place of a client's buffer, the frame changed all
        // of the display.
        let changed = self.damage.last_damage().filter(|_| !from_client);
        if self.overlays.iter().any(|overlay| overlay.wanted.is_some()) {
            self.frames.shown(changed);
        } else {
            self.frames
                .drawn(target, drawing.at, changed, drawing.cursor, transform);
        }
    }

    /// Draws what changed into a free buffer and queues it, with what
    /// changed of the signal and of the cursor on its plane; whether what
    /// the display shows changes.
    #[expect(
        clippy::too_many_lines,
        reason = "acquires a slot, draws, commits and tracks the slot in one place"
    )]
    pub fn queue(
        &mut self,
        gpu: &mut Gpu,
        device: &Device,
        elements: Vec<OutputElement>,
        clear: [f32; 4],
        logging: bool,
        drawing: Drawing,
    ) -> bool {
        let signal_changed = self.committed.as_ref() != Some(&self.wanted);
        let cursor_moves = self.moves_cursor(drawing.at);
        let overlays_changed = self.overlays.iter().any(Overlay::changed);
        // A client's buffer shown as it is gives way to the swapchain's.
        let from_client = self.direct_shown.is_some();
        let Some(swapchain) = &self.swapchain else {
            return false;
        };
        let Some((slot, age)) = swapchain.acquire() else {
            return false;
        };
        let Some(target) = self.targets.get(slot).cloned().flatten() else {
            return false;
        };
        let transform = self.output.current_transform();
        let (width, height) = target.size();
        let size =
            transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
        let drawn = if from_client || self.modeset() {
            self.damage
                .slot_frame(elements, size, slot, age == 0, clear)
        } else {
            self.damage
                .changed_slot_frame(elements, size, slot, age == 0, clear)
        };
        let changed = !drawn.is_empty();
        (self.submitted, self.ticket) = (None, None);
        (self.areas, self.largest) = logging.then(|| super::picture::logged(&drawn)).unzip();
        let shows = changed || cursor_moves || overlays_changed || from_client;
        if !shows && !signal_changed {
            return false;
        }
        let ended = if changed {
            let rendered = gpu
                .renderer
                .frame(&target, (width, height))
                .and_then(|mut frame| {
                    scene::draw(&mut frame, &drawn, size, transform, clear)?;
                    frame.finish()
                });
            match rendered {
                Ok(ended) => {
                    (self.submitted, self.ticket) = (Some(Instant::now()), Some(ended.ticket()));
                    Some(ended)
                }
                Err(error) => {
                    if !error.is_device_lost() {
                        warn!("{} could not be drawn: {error}", self.output.name());
                    }
                    self.damage.reset();
                    return false;
                }
            }
        } else {
            None
        };
        let swapchain = self.swapchain.as_mut();
        if changed && !copied(swapchain, &self.output, gpu, &target, slot, &drawn.damage) {
            self.damage.reset();
            return false;
        }
        let modeset = self.modeset();
        // The primary plane flips to a frame that changed, or to set the
        // display up or take it back from a client's buffer: then what the
        // buffer holds is the last frame, whole.
        let primary = if changed || modeset || from_client {
            Primary::Slot(slot)
        } else {
            Primary::Kept
        };
        let fence = ended.as_ref().and_then(vulkan::Ended::sync_file);
        let committed = self.commit(device, &primary, fence, modeset, false, Some(drawing.at));
        let Some(swapchain) = &mut self.swapchain else {
            return false;
        };
        match committed {
            Ok(()) => {
                match primary {
                    Primary::Slot(slot) if changed => swapchain.queue(slot),
                    // Flipped to as it is, it holds the frame the tracker
                    // last counted for it.
                    Primary::Slot(slot) => swapchain.queue_kept(slot),
                    Primary::Kept | Primary::Client(_) => {}
                }
                if changed || from_client {
                    self.keep_frame(&target, drawing, from_client, transform);
                }
                self.torn = false;
                self.proven = true;
                shows
            }
            Err(error) => {
                if changed {
                    swapchain.drawn(slot);
                }
                if !std::mem::replace(&mut self.failing, true) {
                    warn!("{} did not take its frame: {error}", self.output.name());
                }
                // Tried alone, the overlays may still not go with the rest.
                for overlay in &self.overlays {
                    if let Some(on) = &overlay.wanted {
                        self.promotions.refused(on.id);
                    }
                }
                // Taken in and drawn, a format the card calls invalid is the
                // card's to refuse.
                if !self.proven && error.os_error() == Some(libc::EINVAL) {
                    self.refused.push(swapchain.format());
                    self.swapchain = None;
                }
                false
            }
        }
    }

    /// Updates the covering fullscreen window and resets its rhythm when a
    /// different window takes over.
    pub fn note_game(&mut self, game: Option<(WindowId, u64)>, now: Instant) {
        self.queued_game_commits = match (self.game, game) {
            (Some((prev_id, prev_frames)), Some((id, frames))) if prev_id == id => {
                frames.saturating_sub(prev_frames)
            }
            _ => {
                self.rhythm.forget();
                u64::from(game.is_some())
            }
        };
        self.game = game;
        self.queued_at = now;
    }

    /// Whether a frame may be drawn now for the refresh after the one a
    /// frame is queued for: at a fixed rate, with the signal as committed,
    /// a composited queued frame, no direct-scanout buffer shown, no overlays
    /// in use, and nothing taking pictures of the display, all of which only
    /// a frame drawn after it is shown may change. Covering fullscreen windows
    /// draw ahead only when their commit pace exceeds half the display rate.
    pub fn draws_ahead(&self) -> bool {
        let pace_allows = self.game.is_none() || self.rhythm.exceeds_half_rate(self.period());
        self.queued
            && self.ahead.is_none()
            && !self.ahead_tried
            && !self.dark
            && !self.following()
            && pace_allows
            && self.committed.as_ref() == Some(&self.wanted)
            && !matches!(self.primary_queued, Queued::Client(_))
            && self.direct_shown.is_none()
            && self.overlays.iter().all(Overlay::is_off)
            && self.captures.is_empty()
            && self.captured.is_none()
            && self
                .swapchain
                .as_ref()
                .is_some_and(|swapchain| !swapchain.is_in_memory())
    }

    /// Draws what changed into a free buffer for the refresh after the one
    /// a frame is queued for, to be committed once that one is shown:
    /// whether there was anything to draw.
    pub fn queue_ahead(
        &mut self,
        gpu: &mut Gpu,
        elements: Vec<OutputElement>,
        clear: [f32; 4],
        logging: bool,
        drawing: Drawing,
    ) -> bool {
        let Some(swapchain) = &self.swapchain else {
            return false;
        };
        let Some((slot, age)) = swapchain.acquire() else {
            return false;
        };
        let Some(target) = self.targets.get(slot).cloned().flatten() else {
            return false;
        };
        let transform = self.output.current_transform();
        let (width, height) = target.size();
        let size =
            transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
        let drawn = self
            .damage
            .changed_slot_frame(elements, size, slot, age == 0, clear);
        if drawn.is_empty() {
            return false;
        }
        (self.areas, self.largest) = logging.then(|| super::picture::logged(&drawn)).unzip();
        let rendered = gpu
            .renderer
            .frame(&target, (width, height))
            .and_then(|mut frame| {
                scene::draw(&mut frame, &drawn, size, transform, clear)?;
                frame.finish()
            });
        let ended = match rendered {
            Ok(ended) => ended,
            Err(error) => {
                if !error.is_device_lost() {
                    warn!("{} could not be drawn: {error}", self.output.name());
                }
                self.damage.reset();
                return false;
            }
        };
        self.submitted = Some(Instant::now());
        self.ticket = Some(ended.ticket());
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.ahead(slot);
        }
        self.ahead = Some(Ahead {
            slot,
            target,
            ended,
            drawing,
            transform,
            flip: Flip::new(Instant::now()),
            game: None,
            feedback: None,
        });
        true
    }

    /// The frame queued was shown: commits the one drawn ahead of it, unless
    /// the display or its signal changed since. Whether it did.
    pub fn commit_ahead(&mut self, device: &Device) -> bool {
        let Some(ahead) = self.ahead.take() else {
            return false;
        };
        let Some(swapchain) = &mut self.swapchain else {
            return false;
        };
        if self.queued || self.dark || self.committed.as_ref() != Some(&self.wanted) {
            swapchain.forget_ahead();
            return false;
        }
        let primary = Primary::Slot(ahead.slot);
        let fence = ahead.ended.sync_file();
        let committed = self.commit(
            device,
            &primary,
            fence,
            false,
            false,
            Some(ahead.drawing.at),
        );
        let Some(swapchain) = &mut self.swapchain else {
            return false;
        };
        match committed {
            Ok(()) => {
                swapchain.queue_ahead();
                self.keep_frame(&ahead.target, ahead.drawing, false, ahead.transform);
                self.flip = ahead.flip;
                self.feedback = ahead.feedback;
                self.note_game(ahead.game, Instant::now());
                self.torn = false;
                true
            }
            Err(error) => {
                swapchain.forget_ahead();
                if !std::mem::replace(&mut self.failing, true) {
                    warn!(
                        "{} did not take the frame drawn ahead: {error}",
                        self.output.name()
                    );
                }
                false
            }
        }
    }

    /// The topmost of `elements` where its client's buffer covers the whole
    /// display, opaque and as it is, for the primary plane to show the
    /// buffer itself, scaled if it is smaller, where the card can: in SDR,
    /// set up already. On a turned display, a buffer its client turned the
    /// same way has its rows as the panel has its.
    pub fn covering<'a>(
        &self,
        device: &Device,
        elements: &'a [OutputElement],
    ) -> Option<&'a OutputElement> {
        if self.target != Target::SDR || self.modeset() {
            return None;
        }
        let (width, height) = self.wanted.mode?.size();
        let size = Size::<i32, Buffer>::from((i32::from(width), i32::from(height)));
        let turn = self.output.current_transform();
        let whole = Rectangle::from_size(
            turn.transform_size(Size::<i32, Physical>::from((size.w, size.h))),
        );
        let element = elements.first()?;
        let (Draw::Texture(sampled), Some(held)) = (&element.draw, scene::client_buffer(element))
        else {
            tracing::trace!(
                output = self.output.name(),
                kind = element.kind(),
                geometry = ?element.geometry,
                alpha = element.alpha,
                "the topmost element is no client's buffer, so the frame is drawn"
            );
            return None;
        };
        let dmabuf = &held.dmabuf;
        let format = dmabuf.format();
        let opaque = OPAQUE_FOURCCS.contains(&format.fourcc)
            || element
                .opaque
                .iter()
                .any(|region| region.contains_rect(whole));
        let unturned = sampled.transform == turn && !dmabuf.y_inverted();
        let whole_buffer =
            direct_source_rect(element.geometry, whole, sampled.src, dmabuf.size(), turn).is_some();
        let unblended = element.alpha.to_bits() == 1.0f32.to_bits()
            && element.clip.is_none_or(|clip| clip.contains_rect(whole))
            && opaque;
        let taken = self.plane.takes(format)
            && yuv::reads_rightly(&self.plane, device.caps().fixed_bt601, held)
            && !self.unscannable.iter().any(|weak| *weak == dmabuf.weak());
        let shown = unturned && whole_buffer && unblended && taken;
        if !shown {
            tracing::trace!(
                output = self.output.name(),
                unturned,
                whole_buffer,
                unblended,
                taken,
                "a client's buffer is drawn, not shown as it is"
            );
        }
        shown.then_some(element)
    }

    /// Queues the client buffer `element` shows on the primary plane as it
    /// is, with what changed of the signal and of the cursor, at once where
    /// `tearing` and the card can; whether what the display shows changes,
    /// none where the card does not take the buffer, for it to be drawn
    /// instead.
    pub fn queue_direct(
        &mut self,
        device: &Device,
        element: &OutputElement,
        tearing: bool,
    ) -> Option<bool> {
        let Draw::Texture(sampled) = &element.draw else {
            return None;
        };
        let (width, height) = self.wanted.mode?.size();
        let turn = self.output.current_transform();
        let whole = Rectangle::from_size(turn.transform_size(Size::<i32, Physical>::from((
            i32::from(width),
            i32::from(height),
        ))));
        let held = scene::client_buffer(element)?.clone();
        let dmabuf = held.dmabuf.clone();
        let src = direct_source_rect(element.geometry, whole, sampled.src, dmabuf.size(), turn)?;
        let framebuffer = self.framebuffer_of(device, &dmabuf)?;
        let same = self
            .direct_shown
            .as_ref()
            .is_some_and(|shown| Rc::ptr_eq(&shown.framebuffer, &framebuffer) && shown.src == src);
        let signal_changed = self.committed.as_ref() != Some(&self.wanted);
        let cursor_changed = self.cursor.is_some() && self.committed_cursor != self.wanted_cursor;
        for overlay in &mut self.overlays {
            overlay.wanted = None;
        }
        let overlays_changed = self.overlays.iter().any(Overlay::changed);
        if same && !signal_changed && !cursor_changed && !overlays_changed {
            return Some(false);
        }
        let primary = if same {
            Primary::Kept
        } else {
            Primary::Client(Scanned {
                framebuffer,
                held,
                src,
            })
        };
        // A flip at once may change the buffer alone, for one laid out as
        // the one shown.
        let primary_only = !same && !signal_changed && !cursor_changed && !overlays_changed;
        let immediate = tearing
            && device.caps().async_flips
            && !self.async_refused
            && primary_only
            && self.plane.flips_at_once(dmabuf.format())
            && match (&primary, &self.direct_shown) {
                (Primary::Client(next), Some(shown)) => next.laid_out_as(shown),
                _ => false,
            };
        let mut committed = self.commit(device, &primary, None, false, immediate, None);
        let mut async_flip = immediate;
        if immediate && let Err(error) = &committed {
            async_flip = false;
            if !is_transient_kms_error(error) {
                tracing::info!("{} waits for the refresh: {error}", self.output.name());
                self.async_refused = true;
            }
            committed = self.commit(device, &primary, None, false, false, None);
        }
        match committed {
            Ok(()) => {
                self.torn = async_flip;
                Some(!same || cursor_changed || overlays_changed)
            }
            Err(error) => {
                tracing::debug!(
                    "{} could not show a client's buffer as it is: {error}",
                    self.output.name()
                );
                if primary_only && !is_transient_kms_error(&error) {
                    self.unscannable.retain(|weak| !weak.is_gone());
                    self.unscannable.push(dmabuf.weak());
                }
                None
            }
        }
    }

    /// Takes the windows of `elements` that go on overlay planes out of
    /// them, for the frame drawn to show what is under them, where
    /// `allowed`: those whose own buffer shows them as they are, opaque, with
    /// nothing over them, that stayed so for long enough, in layouts the card
    /// takes.
    pub fn assign_overlays(
        &mut self,
        device: &Device,
        elements: &mut Vec<OutputElement>,
        allowed: bool,
    ) {
        let on: Vec<Id> = self
            .overlays
            .iter()
            .filter_map(Overlay::committed_id)
            .collect();
        for overlay in &mut self.overlays {
            overlay.wanted = None;
        }
        if self.overlays.is_empty() {
            return;
        }
        let fit: Vec<(Id, Rectangle<i32, Physical>)> = if allowed
            && self.target == Target::SDR
            && !self.modeset()
            && let Some(mode) = self.wanted.mode
        {
            let (width, height) = mode.size();
            let panel = Size::<i32, Physical>::from((i32::from(width), i32::from(height)));
            let whole = Rectangle::from_size(self.output.current_transform().transform_size(panel));
            elements
                .iter()
                .enumerate()
                .filter(|(index, element)| {
                    self.fits_overlay(device, element, whole)
                        && !elements[..*index].iter().any(|above| {
                            above
                                .area()
                                .is_some_and(|area| area.overlaps(element.geometry))
                        })
                })
                .map(|(_, element)| (element.id, element.geometry))
                .collect()
        } else {
            Vec::new()
        };
        let promoted = self.promotions.frame(&fit, &on);
        // A window on a plane stays on it; the rest take the planes left.
        let mut order: Vec<Id> = promoted
            .iter()
            .copied()
            .filter(|id| on.contains(id))
            .collect();
        order.extend(promoted.iter().copied().filter(|id| !on.contains(id)));
        for id in order {
            let Some(element) = elements.iter().find(|element| element.id == id) else {
                continue;
            };
            let Some(on_plane) = self.on_plane(device, element) else {
                continue;
            };
            let free = |overlay: &Overlay| {
                overlay.wanted.is_none()
                    && overlay.plane.takes(on_plane.format)
                    && overlay
                        .committed_id()
                        .is_none_or(|shown| shown == id || !promoted.contains(&shown))
            };
            let index = self
                .overlays
                .iter()
                .position(|overlay| overlay.committed_id() == Some(id) && free(overlay))
                .or_else(|| self.overlays.iter().position(free));
            if let Some(index) = index {
                self.overlays[index].wanted = Some(on_plane);
            }
        }
        if self.overlays.iter().any(Overlay::untried) {
            let mut request = Request::new();
            let taken = self
                .overlays
                .iter()
                .try_for_each(|overlay| overlay.build(&mut request, self.crtc.handle, false))
                .is_ok_and(|()| device.test(&request, Commit::default()));
            if !taken {
                tracing::debug!("{} keeps its windows drawn", self.output.name());
                for overlay in &mut self.overlays {
                    if overlay.untried()
                        && let Some(on) = overlay.wanted.take()
                    {
                        self.promotions.refused(on.id);
                    }
                }
            }
        }
        let shown: Vec<Id> = self
            .overlays
            .iter()
            .filter_map(|overlay| overlay.wanted.as_ref().map(|on| on.id))
            .collect();
        elements.retain(|element| !shown.contains(&element.id));
    }

    fn fits_overlay(
        &self,
        device: &Device,
        element: &OutputElement,
        whole: Rectangle<i32, Physical>,
    ) -> bool {
        let Draw::Texture(sampled) = &element.draw else {
            return false;
        };
        let Some(held) = scene::client_buffer(element) else {
            return false;
        };
        let format = held.dmabuf.format();
        let opaque = OPAQUE_FOURCCS.contains(&format.fourcc)
            || element
                .opaque
                .iter()
                .any(|region| region.contains_rect(element.geometry));
        !element.geometry.is_empty()
            && self
                .overlays
                .iter()
                .all(|overlay| yuv::reads_rightly(&overlay.plane, device.caps().fixed_bt601, held))
            && whole.contains_rect(element.geometry)
            && element.alpha.to_bits() == 1.0f32.to_bits()
            && element
                .clip
                .is_none_or(|clip| clip.contains_rect(element.geometry))
            && sampled.transform == self.output.current_transform()
            && !held.dmabuf.y_inverted()
            && !sampled.src.is_empty()
            && opaque
            && !self
                .unscannable
                .iter()
                .any(|weak| *weak == held.dmabuf.weak())
    }

    fn on_plane(&mut self, device: &Device, element: &OutputElement) -> Option<OnPlane> {
        let Draw::Texture(sampled) = &element.draw else {
            return None;
        };
        let held = scene::client_buffer(element)?.clone();
        let (width, height) = self.wanted.mode?.size();
        let panel = Size::<i32, Physical>::from((i32::from(width), i32::from(height)));
        let dst = on_panel_area(element.geometry, self.output.current_transform(), panel);
        let framebuffer = self.framebuffer_of(device, &held.dmabuf)?;
        let format = held.dmabuf.format();
        let fixed = |value: f64| (value * 65536.0).round() as u64;
        let src = sampled.src;
        Some(OnPlane {
            id: element.id,
            framebuffer,
            format,
            src: [
                fixed(src.loc.x),
                fixed(src.loc.y),
                fixed(src.size.w),
                fixed(src.size.h),
            ],
            dst,
            held,
        })
    }

    /// A framebuffer of a client's dmabuf, made once and kept while the
    /// client cycles through its buffers; none where the card refuses it.
    fn framebuffer_of(&mut self, device: &Device, dmabuf: &Dmabuf) -> Option<Rc<Framebuffer>> {
        drop(dmabuf.take_imported());
        let weak = dmabuf.weak();
        if let Some(entry) = self.scanned.iter().find(|entry| entry.weak == weak) {
            return Some(Rc::clone(&entry.framebuffer));
        }
        let planes: Vec<DmabufPlane<'_>> = dmabuf
            .planes()
            .iter()
            .map(|plane| DmabufPlane {
                fd: plane.fd.as_fd(),
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect();
        let size = dmabuf.size();
        let format = dmabuf.format();
        let made = device.framebuffer(
            (size.w.cast_unsigned(), size.h.cast_unsigned()),
            format.fourcc,
            format.modifier,
            &planes,
        );
        match made {
            Ok(framebuffer) => {
                let framebuffer = Rc::new(framebuffer);
                self.scanned.push(CachedFb {
                    weak,
                    framebuffer: Rc::clone(&framebuffer),
                    checked: [false; 2],
                });
                Some(framebuffer)
            }
            Err(error) => {
                tracing::debug!("a client's buffer cannot be shown as it is: {error}");
                if !is_transient_kms_error(&error) {
                    self.unscannable.retain(|known| !known.is_gone());
                    self.unscannable.push(weak);
                }
                None
            }
        }
    }

    fn cursor_changed(&self) -> bool {
        self.cursor.is_some() && self.committed_cursor != self.wanted_cursor
    }

    fn can_skip_check(&self, primary: &Primary, how: Commit) -> bool {
        let primary_proven = match primary {
            Primary::Kept => true,
            Primary::Slot(_) => self.proven && self.direct_shown.is_none(),
            Primary::Client(next) => {
                let same_layout = self.direct_shown.as_ref().is_some_and(|shown| {
                    next.laid_out_as(shown) && next.held.encoding == shown.held.encoding
                });
                let fb_checked = self.scanned.iter().any(|entry| {
                    Rc::ptr_eq(&entry.framebuffer, &next.framebuffer)
                        && entry.checked[usize::from(how.immediate)]
                });
                same_layout && fb_checked
            }
        };
        LayoutCheck {
            proven: self.layout_proven,
            failing: self.failing,
            modeset: how.modeset,
            cursor_changed: self.cursor_changed(),
            overlays_changed: self.overlays.iter().any(Overlay::changed),
            signal_same: self.committed.as_ref() == Some(&self.wanted),
            immediate_same: self.checked_immediate == how.immediate,
            primary_proven,
        }
        .can_skip()
    }

    fn record_checked(&mut self, primary: &Primary, how: Commit) {
        if how.modeset || self.committed.as_ref() != Some(&self.wanted) {
            for entry in &mut self.scanned {
                entry.checked = [false; 2];
            }
        }
        if let Primary::Client(scanned) = primary
            && let Some(entry) = self
                .scanned
                .iter_mut()
                .find(|entry| Rc::ptr_eq(&entry.framebuffer, &scanned.framebuffer))
        {
            entry.checked[usize::from(how.immediate)] = true;
        }
        self.layout_proven = true;
        self.checked_immediate = how.immediate;
    }

    fn check_commit(
        &mut self,
        device: &Device,
        request: &Request,
        primary: &Primary,
        fence: Option<BorrowedFd<'_>>,
        how: Commit,
        shown: Option<Instant>,
    ) -> Result<bool, KmsError> {
        if self.can_skip_check(primary, how) {
            return Ok(false);
        }
        if let Err(error) = device.check(request, how) {
            if !how.modeset
                && self.retry_without_seamless_mode(device, primary, fence, how.immediate, shown)
            {
                return Ok(true);
            }
            return Err(error);
        }
        Ok(false)
    }

    fn resets_async_refusal(&self) -> bool {
        self.committed
            .as_ref()
            .is_some_and(|before| self.wanted.resets_async_refusal(before))
    }

    fn modeset(&self) -> bool {
        let Some(committed) = &self.committed else {
            return true;
        };
        if !self.wanted.modeset_from(committed) {
            return false;
        }
        if self.wanted.colorspace != committed.colorspace
            || self.wanted.metadata != committed.metadata
            || self.wanted.max_bpc != committed.max_bpc
        {
            return true;
        }
        match (committed.mode, self.wanted.mode) {
            (Some(before), Some(after)) => {
                before.size() != after.size() || !self.refresh_policy.is_seamless(after)
            }
            _ => true,
        }
    }

    fn commit(
        &mut self,
        device: &Device,
        primary: &Primary,
        fence: Option<BorrowedFd<'_>>,
        modeset: bool,
        immediate: bool,
        shown: Option<Instant>,
    ) -> Result<(), KmsError> {
        let framebuffer = match primary {
            Primary::Kept => None,
            Primary::Slot(slot) => self.swapchain.as_ref().map(|swapchain| {
                let (width, height) = swapchain.size();
                (
                    swapchain.slot(*slot).framebuffer(),
                    [0, 0, u64::from(width) << 16, u64::from(height) << 16],
                )
            }),
            Primary::Client(scanned) => Some((scanned.framebuffer.handle(), scanned.src)),
        };
        if modeset
            && matches!(self.committed_cursor, CursorShown::At(..))
            && !matches!(self.wanted_cursor, CursorShown::At(..))
        {
            self.cursor_off(device)?;
        }
        let cursor_changed = self.cursor.is_some() && self.committed_cursor != self.wanted_cursor;
        let signal_changed = self.committed.as_ref() != Some(&self.wanted);
        let overlays_changed = self.overlays.iter().any(Overlay::changed);
        let primary_only = matches!(primary, Primary::Client(_))
            && !modeset
            && !signal_changed
            && !cursor_changed
            && !overlays_changed;
        let fences = self.commit_fences(fence, cursor_changed);
        let what = self.describe_commit(primary, cursor_changed, modeset, immediate);
        let mut request = Request::new();
        let before = self.committed.as_ref().filter(|_| !modeset);
        // The thread commits it after this returns, with a fence of its own.
        let fence = fence.and_then(|fd| fd.try_clone_to_owned().ok());
        let blobs = self.build(
            &mut request,
            device,
            framebuffer,
            fence.as_ref().map(AsRawFd::as_raw_fd),
            before,
        )?;
        if let Primary::Client(scanned) = primary {
            yuv::set_encoding(&mut request, &self.plane, &scanned.held)?;
        }
        let cursor_fence = self.build_cursor(&mut request, modeset)?;
        for overlay in &self.overlays {
            overlay.build(&mut request, self.crtc.handle, modeset)?;
        }
        let how = Commit {
            modeset,
            event: true,
            immediate,
        };
        let hold = self.held_back(&mut request, shown, modeset || immediate)?;
        // Refused here, the caller can still show the frame otherwise.
        if self.check_commit(
            device,
            &request,
            primary,
            fence.as_ref().map(AsFd::as_fd),
            how,
            shown,
        )? {
            return Ok(());
        }
        if hold.is_some()
            && let Some(fence) = &fence
            && let Some(by) = self.fence_deadline()
        {
            want_signalled_by(fence.as_fd(), by);
        }
        self.hint_client_fence(primary, immediate);
        let unheld = hold.is_none();
        let committed_at = Instant::now();
        let serial = self
            .commits
            .commit(request, how, (blobs, fence, cursor_fence), hold)?;
        let pending = Pending {
            at: committed_at,
            what,
            fences,
            serial,
            primary_only,
            immediate,
        };
        self.record_queued(primary, how, unheld, cursor_changed, pending);
        Ok(())
    }

    fn commit_fences(
        &self,
        fence: Option<BorrowedFd<'_>>,
        cursor_changed: bool,
    ) -> Vec<(&'static str, OwnedFd)> {
        let mut fences = Vec::new();
        if let Some(fence) = fence.and_then(|fd| fd.try_clone_to_owned().ok()) {
            fences.push(("frame", fence));
        }
        if cursor_changed
            && let Some(fence) = self
                .cursor
                .as_ref()
                .and_then(|cursor| cursor.fence.as_ref())
                .and_then(vulkan::Ended::sync_file)
                .and_then(|fd| fd.try_clone_to_owned().ok())
        {
            fences.push(("cursor", fence));
        }
        fences
    }

    fn record_queued(
        &mut self,
        primary: &Primary,
        how: Commit,
        unheld: bool,
        cursor_changed: bool,
        pending: Pending,
    ) {
        self.record_cursor_commit(unheld, cursor_changed, pending.at);
        self.cursor_queued();
        for overlay in &mut self.overlays {
            overlay.queued_now();
        }
        self.record_checked(primary, how);
        self.async_refused &= !self.resets_async_refusal();
        self.committed = Some(self.wanted.clone());
        self.queued = true;
        self.pending = Some(pending);
        self.failing = false;
        self.primary_queued = match primary {
            Primary::Kept => Queued::Kept,
            Primary::Slot(_) => Queued::Swapchain,
            Primary::Client(scanned) => Queued::Client(scanned.clone()),
        };
    }

    fn describe_commit(
        &self,
        primary: &Primary,
        cursor_changed: bool,
        modeset: bool,
        immediate: bool,
    ) -> String {
        format!(
            "primary={} cursor={} overlays={} signal={} modeset={} immediate={}",
            match primary {
                Primary::Kept => "kept",
                Primary::Slot(_) => "drawn",
                Primary::Client(_) => "client",
            },
            if cursor_changed { "changed" } else { "kept" },
            self.overlays
                .iter()
                .filter(|overlay| overlay.changed())
                .count(),
            u8::from(self.committed.as_ref() != Some(&self.wanted)),
            u8::from(modeset),
            u8::from(immediate),
        )
    }

    /// Retries a rejected flip with the previously committed mode. Rejects the
    /// candidate mode only if reverting it makes the commit pass, avoiding
    /// false blacklisting when an overlay or direct-scanout plane caused the failure.
    fn retry_without_seamless_mode(
        &mut self,
        device: &Device,
        primary: &Primary,
        fence: Option<BorrowedFd<'_>>,
        immediate: bool,
        shown: Option<Instant>,
    ) -> bool {
        let Some((previous, rejected)) = self
            .committed
            .as_ref()
            .and_then(|before| before.mode)
            .zip(self.wanted.mode)
            .filter(|(previous, next)| previous != next)
        else {
            return false;
        };
        self.wanted.mode = Some(previous);
        if self
            .commit(device, primary, fence, false, immediate, shown)
            .is_ok()
        {
            self.refresh_policy.reject(rejected);
            return true;
        }
        self.wanted.mode = Some(rejected);
        false
    }

    fn held_back(
        &self,
        request: &mut Request,
        shown: Option<Instant>,
        at_once: bool,
    ) -> Result<Option<Hold>, KmsError> {
        let hold = shown.and_then(|shown| self.hold_for(shown, at_once));
        if let (Some(_), Some(cursor)) = (&hold, &self.cursor) {
            let (plane, props) = (cursor.plane.handle, &cursor.plane.props);
            request.set(plane, props, "CRTC_ID", raw(self.crtc.handle))?;
        }
        Ok(hold)
    }

    /// Whether the cursor is currently placed on its hardware plane.
    pub fn cursor_shown(&self) -> bool {
        matches!(self.wanted_cursor, CursorShown::At(..))
    }

    fn hold_for(&self, shown: Instant, at_once: bool) -> Option<Hold> {
        if at_once || !self.pointing.leads || self.wanted.vrr {
            return None;
        }
        let CursorShown::At(..) = self.wanted_cursor else {
            return None;
        };
        let cursor = self.cursor.as_ref()?;
        let period = self.period();
        let until = shown.checked_sub(direct_lead(period).ahead)?;
        if until <= Instant::now() {
            return None;
        }
        let props = &cursor.plane.props;
        Some(Hold {
            until,
            plane: cursor.plane.handle.into(),
            x: props.handle("CRTC_X")?,
            y: props.handle("CRTC_Y")?,
            feed: Arc::clone(&self.feed),
        })
    }

    fn moves_cursor(&self, shown: Instant) -> bool {
        let changed = self.cursor.is_some() && self.committed_cursor != self.wanted_cursor;
        let follows = self.pointing.moved && self.hold_for(shown, self.modeset()).is_some();
        changed || follows
    }

    fn hint_client_fence(&self, primary: &Primary, immediate: bool) {
        if immediate {
            return;
        }
        let Primary::Client(scanned) = primary else {
            return;
        };
        if scanned.held.dmabuf.written() {
            return;
        }
        let by = if self.wanted.vrr {
            let expected = self.rhythm.expected_interval(self.longest);
            vrr_fence_deadline(self.refreshed, self.period(), self.longest, expected)
        } else {
            self.fence_deadline()
        };
        let Some(by) = by else {
            return;
        };
        for plane in scanned.held.dmabuf.planes() {
            if let Ok(sync_file) = vulkan::export_sync_file(plane.fd.as_fd(), vulkan::Access::Read)
            {
                want_signalled_by(sync_file.as_fd(), by);
            }
        }
    }

    fn fence_deadline(&self) -> Option<Instant> {
        let mode = self.wanted.mode?;
        let period = self.period();
        let (_, active) = mode.size();
        let (sync_start, _, lines) = mode.vsync();
        Some(fence_deadline(
            Instant::now(),
            self.refreshed,
            period,
            (active.min(sync_start), lines),
        ))
    }

    /// Whether a commit is held back for the pointer to move the cursor.
    pub fn holds_for_cursor(&self) -> bool {
        self.feed.waiting()
    }

    /// Tells the commit held back where the cursor `painted` shows goes on
    /// the panel, the pointer having moved since its frame, while the plane
    /// holds that image for it. That is the image committed: a frame drawn
    /// ahead meanwhile may want another.
    pub fn follow_cursor(&self, painted: &Painted) {
        let CursorShown::At(slot, _) = self.committed_cursor else {
            return;
        };
        let (Some(cursor), Some(mode)) = (&self.cursor, self.wanted.mode) else {
            return;
        };
        let shown = &painted.elements[painted.cursor.clone()];
        let Some(area) = shown
            .iter()
            .map(|element| element.geometry)
            .reduce(Rectangle::merge)
        else {
            return;
        };
        let origin = Point::default() - area.loc;
        let image: Vec<OutputElement> = shown
            .iter()
            .map(|element| element.bare().moved(origin))
            .collect();
        let turn = self.output.current_transform();
        if cursor.turn != turn || !unchanged(&cursor.images[slot], &image) {
            return;
        }
        let (width, height) = cursor.swapchain.size();
        let side = turn.transform_size(Size::<i32, Physical>::from((
            width.cast_signed(),
            height.cast_signed(),
        )));
        let (across, down) = mode.size();
        let display = Size::from((i32::from(across), i32::from(down)));
        self.feed.moved(on_panel(area.loc, side, turn, display));
    }

    fn record_cursor_commit(&mut self, unheld: bool, cursor_changed: bool, at: Instant) {
        self.cursor_commit_at =
            unheld_cursor_moved(unheld, cursor_changed, self.cursor_shown(), at);
    }

    /// When the commit shown was made for a hardware cursor move: from the
    /// cursor hold when held back, or from submission when committed directly.
    pub fn take_cursor_moved(&mut self) -> Option<Instant> {
        let direct = self.cursor_commit_at.take();
        let Some(made) = self.feed.take_made() else {
            return direct;
        };
        if let (Some(at), CursorShown::At(slot, _)) = (made.cursor, self.committed_cursor) {
            self.committed_cursor = CursorShown::At(slot, at);
        }
        Some(made.at)
    }

    fn cursor_off(&mut self, device: &Device) -> Result<(), KmsError> {
        self.commits.idle();
        let mut request = Request::new();
        self.build_cursor(&mut request, true)?;
        device.commit(&request, Commit::default())?;
        self.committed_cursor = CursorShown::Off;
        Ok(())
    }

    fn cursor_queued(&mut self) {
        let Some(cursor) = &mut self.cursor else {
            return;
        };
        if let CursorShown::At(slot, _) = self.wanted_cursor {
            cursor.swapchain.queue(slot);
        }
        cursor.fence = None;
        self.committed_cursor = self.wanted_cursor;
    }

    /// Takes up `plane` for the cursor, where the plane and the GPU both
    /// take linear ARGB8888, in buffers of the smallest size it may have.
    pub fn take_cursor_plane(&mut self, device: &Device, gpu: &mut Gpu, plane: Plane) {
        let format = Format {
            fourcc: AR24,
            modifier: MOD_LINEAR,
        };
        if !plane.takes(format) || !renders(&gpu.render_formats(), format) {
            return;
        }
        let sizes = cursor_sizes(device.caps().cursor);
        let (swapchain, targets) = match cursor_buffers(device, gpu, sizes[0]) {
            Ok(made) => made,
            Err(error) => {
                warn!(
                    "the cursor on {} is drawn with the rest: {error:#}",
                    self.output.name()
                );
                return;
            }
        };
        self.cursor = Some(CursorPlane {
            plane,
            checked: sizes.len() == 1,
            sizes,
            images: vec![Vec::new(); swapchain.len()],
            turn: Transform::Normal,
            targets,
            swapchain,
            retired: Vec::new(),
            fence: None,
        });
    }

    fn fit_cursor(&mut self, device: &Device, gpu: &mut Gpu, area: Size<i32, Physical>) -> bool {
        let turn = self.output.current_transform();
        let lit = self.committed.is_some();
        let crtc = self.crtc.handle;
        let Some(cursor) = &mut self.cursor else {
            return false;
        };
        loop {
            let Some(size) = cursor_size_for(&cursor.sizes, area, turn) else {
                return false;
            };
            if size == cursor.swapchain.size() && cursor.checked {
                return true;
            }
            let last = cursor.sizes.last() == Some(&size);
            if !last && !lit {
                return false;
            }
            if size != cursor.swapchain.size() {
                let (swapchain, targets) = match cursor_buffers(device, gpu, size) {
                    Ok(made) => made,
                    Err(error) => {
                        warn!("no {size:?} buffers for the cursor: {error:#}");
                        cursor.sizes.retain(|&kept| kept != size);
                        continue;
                    }
                };
                let swapchain = std::mem::replace(&mut cursor.swapchain, swapchain);
                let targets = std::mem::replace(&mut cursor.targets, targets);
                cursor.retired.push((swapchain, targets));
                cursor.images = vec![Vec::new(); cursor.swapchain.len()];
                cursor.fence = None;
                // What the plane shows is of the buffers before.
                self.committed_cursor = CursorShown::Unknown;
            }
            // The card's own size is taken as it says.
            let taken = last
                || match takes_cursor(device, crtc, &cursor.plane, &cursor.swapchain) {
                    Some(taken) => taken,
                    None => return false,
                };
            cursor.checked = taken;
            if taken {
                return true;
            }
            cursor.sizes.retain(|&kept| kept != size);
        }
    }

    /// Puts the cursor `painted` shows on its plane where it can go there:
    /// in SDR, fitting the plane's buffers, and not while pictures taken of
    /// the display want it in them. The plane is not turned with the
    /// display, so on a turned one the image is drawn turned into it.
    /// Whether it did, for the rest to be drawn without it.
    pub fn place_cursor(&mut self, device: &Device, gpu: &mut Gpu, painted: &Painted) -> bool {
        self.wanted_cursor = CursorShown::Off;
        let shown = &painted.elements[painted.cursor.clone()];
        if shown.is_empty() || self.captured == Some(true) || self.target != Target::SDR {
            return false;
        }
        let Some(mode) = self.wanted.mode else {
            return false;
        };
        let Some(area) = shown
            .iter()
            .map(|element| element.geometry)
            .reduce(Rectangle::merge)
        else {
            return false;
        };
        if !self.fit_cursor(device, gpu, area.size) {
            return false;
        }
        let turn = self.output.current_transform();
        let Some(cursor) = &mut self.cursor else {
            return false;
        };
        if cursor.turn != turn {
            cursor.images.iter_mut().for_each(Vec::clear);
            cursor.turn = turn;
        }
        let (width, height) = cursor.swapchain.size();
        let side = turn.transform_size(Size::<i32, Physical>::from((
            width.cast_signed(),
            height.cast_signed(),
        )));
        if area.size.w > side.w || area.size.h > side.h {
            return false;
        }
        let origin = Point::default() - area.loc;
        let image: Vec<OutputElement> = shown
            .iter()
            .map(|element| element.bare().moved(origin))
            .collect();
        let slot = if let Some(slot) = cursor
            .images
            .iter()
            .position(|held| unchanged(held, &image))
        {
            slot
        } else {
            let Some((slot, _)) = cursor.swapchain.acquire() else {
                return false;
            };
            let Some(target) = cursor.targets.get(slot) else {
                return false;
            };
            // Drawn from the elements as painted, which keep the
            // buffers they show until the GPU is done with them.
            let drawn = scene::draw_into(
                &mut gpu.renderer,
                target,
                shown
                    .iter()
                    .map(|element| element.clone().moved(origin))
                    .collect(),
                side,
                turn,
                [0.0; 4],
            );
            match drawn {
                Ok(ended) => cursor.fence = Some(ended),
                Err(error) => {
                    if !error.is_device_lost() {
                        warn!("the cursor could not be drawn: {error}");
                    }
                    return false;
                }
            }
            cursor.images[slot] = image;
            slot
        };
        let (across, down) = mode.size();
        let display = Size::from((i32::from(across), i32::from(down)));
        self.wanted_cursor = CursorShown::At(slot, on_panel(area.loc, side, turn, display));
        true
    }

    fn build_cursor(&self, request: &mut Request, all: bool) -> Result<Option<OwnedFd>, KmsError> {
        let Some(cursor) = &self.cursor else {
            return Ok(None);
        };
        if !all && self.committed_cursor == self.wanted_cursor {
            return Ok(None);
        }
        let (plane, props) = (cursor.plane.handle, &cursor.plane.props);
        let CursorShown::At(slot, at) = self.wanted_cursor else {
            request.set(plane, props, "FB_ID", 0)?;
            request.set(plane, props, "CRTC_ID", 0)?;
            return Ok(None);
        };
        let (width, height) = cursor.swapchain.size();
        request.set(
            plane,
            props,
            "FB_ID",
            raw(cursor.swapchain.slot(slot).framebuffer()),
        )?;
        request.set(plane, props, "CRTC_ID", raw(self.crtc.handle))?;
        request.set(plane, props, "SRC_X", 0)?;
        request.set(plane, props, "SRC_Y", 0)?;
        request.set(plane, props, "SRC_W", u64::from(width) << 16)?;
        request.set(plane, props, "SRC_H", u64::from(height) << 16)?;
        // Signed, a cursor half off the display's top left.
        request.set(plane, props, "CRTC_X", i64::from(at.x).cast_unsigned())?;
        request.set(plane, props, "CRTC_Y", i64::from(at.y).cast_unsigned())?;
        request.set(plane, props, "CRTC_W", u64::from(width))?;
        request.set(plane, props, "CRTC_H", u64::from(height))?;
        if (all || !matches!(self.committed_cursor, CursorShown::At(..)))
            && let Some(cursor_zpos) = Zpos::of(&cursor.plane).filter(|zpos| zpos.mutable)
            && let Some((low, high)) = cursor_zpos.range
        {
            let top = self
                .overlays
                .iter()
                .filter_map(Overlay::effective_zpos)
                .chain(Zpos::of(&self.plane).map(Zpos::base))
                .max()
                .unwrap_or(0);
            let target = top.saturating_add(1).clamp(low, high);
            request.set(plane, props, "zpos", target)?;
        }
        let fence = cursor
            .fence
            .as_ref()
            .and_then(vulkan::Ended::sync_file)
            .filter(|_| props.get("IN_FENCE_FD").is_some())
            .and_then(|fence| fence.try_clone_to_owned().ok());
        if let Some(fence) = &fence {
            let fd = fence.as_raw_fd().cast_unsigned();
            request.set(plane, props, "IN_FENCE_FD", u64::from(fd))?;
        }
        Ok(fence)
    }

    fn build(
        &self,
        request: &mut Request,
        device: &Device,
        framebuffer: Option<(framebuffer::Handle, [u64; 4])>,
        fence: Option<i32>,
        before: Option<&Signal>,
    ) -> Result<Vec<meridian_kms::Blob>, KmsError> {
        let wanted = &self.wanted;
        let mode = wanted
            .mode
            .ok_or(KmsError::Missing("a mode for a display lit"))?;
        let (crtc, crtc_props) = (self.crtc.handle, &self.crtc.props);
        let (connector, connector_props) = (self.connector.handle, &self.connector.props);
        let mut blobs = Vec::new();
        if before.is_none() {
            request.set(connector, connector_props, "CRTC_ID", raw(crtc))?;
            let blob = device.blob_of(&mode)?;
            request.set(crtc, crtc_props, "MODE_ID", blob.id())?;
            blobs.push(blob);
            request.set(crtc, crtc_props, "ACTIVE", 1)?;
            for plane in &self.left_lit {
                request.set(plane.handle, &plane.props, "FB_ID", 0)?;
                request.set(plane.handle, &plane.props, "CRTC_ID", 0)?;
            }
        } else if before.is_some_and(|before| before.mode != wanted.mode) {
            let blob = device.blob_of(&mode)?;
            request.set(crtc, crtc_props, "MODE_ID", blob.id())?;
            blobs.push(blob);
        }
        blobs.extend(self.build_signal(request, device, before)?);
        let Some((framebuffer, [src_x, src_y, src_w, src_h])) = framebuffer else {
            return Ok(blobs);
        };
        let (plane, props) = (self.plane.handle, &self.plane.props);
        if before.is_none()
            && let Some(primary_zpos) = Zpos::of(&self.plane).filter(|zpos| zpos.mutable)
        {
            request.set(plane, props, "zpos", primary_zpos.base())?;
        }
        request.set(plane, props, "FB_ID", raw(framebuffer))?;
        request.set(plane, props, "CRTC_ID", raw(crtc))?;
        request.set(plane, props, "SRC_X", src_x)?;
        request.set(plane, props, "SRC_Y", src_y)?;
        request.set(plane, props, "SRC_W", src_w)?;
        request.set(plane, props, "SRC_H", src_h)?;
        request.set(plane, props, "CRTC_X", 0)?;
        request.set(plane, props, "CRTC_Y", 0)?;
        let (shown_width, shown_height) = mode.size();
        request.set(plane, props, "CRTC_W", u64::from(shown_width))?;
        request.set(plane, props, "CRTC_H", u64::from(shown_height))?;
        if let Some(fence) = fence
            && props.get("IN_FENCE_FD").is_some()
        {
            request.set(
                plane,
                props,
                "IN_FENCE_FD",
                u64::from(fence.cast_unsigned()),
            )?;
        }
        Ok(blobs)
    }

    fn build_signal(
        &self,
        request: &mut Request,
        device: &Device,
        before: Option<&Signal>,
    ) -> Result<Vec<meridian_kms::Blob>, KmsError> {
        let wanted = &self.wanted;
        let (crtc, crtc_props) = (self.crtc.handle, &self.crtc.props);
        let (connector, connector_props) = (self.connector.handle, &self.connector.props);
        let mut blobs = Vec::new();
        if let Some(bpc) = wanted.max_bpc
            && before.is_none_or(|before| before.max_bpc != wanted.max_bpc)
        {
            request.set(connector, connector_props, "max bpc", bpc)?;
        }
        if let Some(colorspace) = wanted.colorspace
            && before.is_none_or(|before| before.colorspace != wanted.colorspace)
        {
            request.set(connector, connector_props, "Colorspace", colorspace)?;
        }
        if connector_props.get("HDR_OUTPUT_METADATA").is_some()
            && before.is_none_or(|before| before.metadata != wanted.metadata)
        {
            let id = match &wanted.metadata {
                Some(metadata) => {
                    let blob = device.blob_of(metadata)?;
                    let id = blob.id();
                    blobs.push(blob);
                    id
                }
                None => 0,
            };
            request.set(connector, connector_props, "HDR_OUTPUT_METADATA", id)?;
        }
        if crtc_props.get("GAMMA_LUT").is_some()
            && before.is_none_or(|before| before.lut != wanted.lut)
        {
            let id = match &wanted.lut {
                Some(lut) => {
                    let blob = device.blob(lut)?;
                    let id = blob.id();
                    blobs.push(blob);
                    id
                }
                None => 0,
            };
            request.set(crtc, crtc_props, "GAMMA_LUT", id)?;
        }
        if crtc_props.get("VRR_ENABLED").is_some()
            && before.is_none_or(|before| before.vrr != wanted.vrr)
        {
            request.set(crtc, crtc_props, "VRR_ENABLED", u64::from(wanted.vrr))?;
        }
        Ok(blobs)
    }

    /// Commits what changed of the signal without a frame, where that is no
    /// modeset, waiting for the card to take it.
    pub fn commit_signal(&mut self, device: &Device) -> Result<(), KmsError> {
        let Some(before) = &self.committed else {
            return Ok(());
        };
        if before == &self.wanted || self.wanted.modeset_from(before) {
            return Ok(());
        }
        self.commits.idle();
        let mut request = Request::new();
        let _blobs = self.build_signal(&mut request, device, Some(before))?;
        device.commit(&request, Commit::default())?;
        self.committed = Some(self.wanted.clone());
        Ok(())
    }

    /// Turns the display off: its CRTC, its connector and its planes.
    pub fn turn_off(&mut self, device: &Device) -> Result<(), KmsError> {
        self.commits.idle();
        let mut request = Request::new();
        let (crtc, crtc_props) = (self.crtc.handle, &self.crtc.props);
        request.set(self.connector.handle, &self.connector.props, "CRTC_ID", 0)?;
        request.set(crtc, crtc_props, "ACTIVE", 0)?;
        request.set(crtc, crtc_props, "MODE_ID", 0)?;
        let cursor = self.cursor.as_ref().map(|cursor| &cursor.plane);
        let overlays = self.overlays.iter().map(|overlay| &overlay.plane);
        for plane in std::iter::once(&self.plane)
            .chain(&self.left_lit)
            .chain(cursor)
            .chain(overlays)
        {
            request.set(plane.handle, &plane.props, "FB_ID", 0)?;
            request.set(plane.handle, &plane.props, "CRTC_ID", 0)?;
        }
        device.commit(
            &request,
            Commit {
                modeset: true,
                ..Commit::default()
            },
        )?;
        self.taken_back();
        self.retired = None;
        Ok(())
    }

    /// Until when what changed in `picture` waits for the next frame of the
    /// window the refresh rate follows, and why, if it does.
    pub fn held(
        &self,
        now: Instant,
        period: Duration,
        picture: &Picture,
        full_rate_pointer: bool,
    ) -> Option<(Instant, &'static str)> {
        if picture.pointer_only(&self.picture) {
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

    /// The formats and modifiers its primary plane scans out.
    pub fn plane_formats(&self) -> Vec<(u32, u64)> {
        self.plane
            .formats
            .iter()
            .map(|format| (format.fourcc, format.modifier))
            .collect()
    }

    /// Lets go of the framebuffer shown without taking it off the display,
    /// for whoever has it next to find it shown.
    pub fn leave_shown(&mut self) {
        if let Some(scanned) = &self.direct_shown {
            scanned.framebuffer.leave();
        } else if let Some(swapchain) = &mut self.swapchain {
            swapchain.leave_shown();
        }
        for overlay in &self.overlays {
            overlay.leave_shown();
        }
    }
}

fn renders(drawn: &[Format], format: Format) -> bool {
    drawn.contains(&format)
}

fn copied(
    swapchain: Option<&mut Swapchain>,
    output: &Output,
    gpu: &mut Gpu,
    target: &Texture,
    slot: usize,
    damage: &[Rectangle<i32, Physical>],
) -> bool {
    let Some(swapchain) = swapchain.filter(|swapchain| swapchain.is_in_memory()) else {
        return true;
    };
    copy_out(gpu, target, swapchain, slot, damage)
        .inspect_err(|error| {
            if !gpu.renderer.device_lost() {
                warn!("{} could not be handed its frame: {error:#}", output.name());
            }
        })
        .is_ok()
}

fn copy_out(
    gpu: &mut Gpu,
    target: &Texture,
    swapchain: &mut Swapchain,
    slot: usize,
    damage: &[Rectangle<i32, Physical>],
) -> anyhow::Result<()> {
    let Some(bounds) = damage.iter().copied().reduce(Rectangle::merge) else {
        return Ok(());
    };
    let image = crate::renderer::read(&mut gpu.renderer, target, bounds)?;
    // RGBA as read back to the little-endian XRGB words of the buffer.
    let pixels: Vec<u8> = image
        .pixels
        .chunks_exact(4)
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], u8::MAX])
        .collect();
    let at = (
        bounds.loc.x.max(0).cast_unsigned(),
        bounds.loc.y.max(0).cast_unsigned(),
    );
    swapchain.write(slot, at, image.width, &pixels)?;
    Ok(())
}

fn cursor_sizes(cap: (u32, u32)) -> Vec<(u32, u32)> {
    let mut sizes: Vec<(u32, u32)> = std::iter::successors(Some(64), |side| Some(side * 2))
        .take_while(|&side| side < cap.0.min(cap.1))
        .map(|side| (side, side))
        .collect();
    sizes.push(cap);
    sizes
}

fn cursor_size_for(
    sizes: &[(u32, u32)],
    area: Size<i32, Physical>,
    turn: Transform,
) -> Option<(u32, u32)> {
    sizes.iter().copied().find(|&(width, height)| {
        let side = turn.transform_size(Size::<i32, Physical>::from((
            width.cast_signed(),
            height.cast_signed(),
        )));
        area.w <= side.w && area.h <= side.h
    })
}

fn cursor_buffers(
    device: &Device,
    gpu: &mut Gpu,
    size: (u32, u32),
) -> anyhow::Result<(Swapchain, Vec<Texture>)> {
    let swapchain = Swapchain::new(device, size, AR24, Some(&[MOD_LINEAR]))?;
    let targets = import_all(gpu, &swapchain)?.into_iter().flatten().collect();
    Ok((swapchain, targets))
}

fn takes_cursor(
    device: &Device,
    crtc: drm_crtc::Handle,
    plane: &Plane,
    swapchain: &Swapchain,
) -> Option<bool> {
    let (width, height) = swapchain.size();
    let (handle, props) = (plane.handle, &plane.props);
    let mut request = Request::new();
    let built = (|| {
        request.set(handle, props, "FB_ID", raw(swapchain.slot(0).framebuffer()))?;
        request.set(handle, props, "CRTC_ID", raw(crtc))?;
        request.set(handle, props, "SRC_X", 0)?;
        request.set(handle, props, "SRC_Y", 0)?;
        request.set(handle, props, "SRC_W", u64::from(width) << 16)?;
        request.set(handle, props, "SRC_H", u64::from(height) << 16)?;
        request.set(handle, props, "CRTC_X", 0)?;
        request.set(handle, props, "CRTC_Y", 0)?;
        request.set(handle, props, "CRTC_W", u64::from(width))?;
        request.set(handle, props, "CRTC_H", u64::from(height))
    })();
    built.ok()?;
    match device.check(&request, Commit::default()) {
        Ok(()) => Some(true),
        Err(error) if matches!(error.os_error(), Some(libc::EINVAL | libc::ERANGE)) => Some(false),
        Err(_) => None,
    }
}

fn import_all(gpu: &mut Gpu, swapchain: &Swapchain) -> anyhow::Result<Vec<Option<Texture>>> {
    let format = swapchain.format();
    let (width, height) = swapchain.size();
    (0..swapchain.len())
        .map(|index| {
            let planes = swapchain.slot(index).planes()?;
            let borrowed: Vec<vulkan::Plane<'_>> = planes
                .iter()
                .map(|plane| vulkan::Plane {
                    fd: std::os::fd::AsFd::as_fd(&plane.fd),
                    offset: plane.offset,
                    stride: plane.stride,
                })
                .collect();
            let texture = gpu.renderer.import_dmabuf(
                &vulkan::Dmabuf {
                    width,
                    height,
                    fourcc: format.fourcc,
                    modifier: format.modifier,
                    planes: &borrowed,
                    encoding: vulkan::Encoding::default(),
                },
                false,
                true,
            )?;
            Ok(Some(texture))
        })
        .collect()
}

pub(super) fn raw(handle: impl Into<u32>) -> u64 {
    u64::from(handle.into())
}

fn on_panel(
    at: Point<i32, Physical>,
    side: Size<i32, Physical>,
    turn: Transform,
    display: Size<i32, Physical>,
) -> Point<i32, Physical> {
    on_panel_area(Rectangle::new(at, side), turn, display).loc
}

fn is_transient_kms_error(error: &KmsError) -> bool {
    matches!(
        error.os_error(),
        Some(libc::EBUSY | libc::EAGAIN | libc::EINTR | libc::ENOMEM)
    )
}

fn unheld_cursor_moved(
    unheld: bool,
    cursor_changed: bool,
    cursor_shown: bool,
    at: Instant,
) -> Option<Instant> {
    (unheld && cursor_changed && cursor_shown).then_some(at)
}

/// KMS 16.16 fixed-point `[src_x, src_y, src_w, src_h]` for direct scanout of
/// a fullscreen client buffer covering `whole`. Allows the 1 px right/bottom
/// overshoot produced by rounding a fractional-scale logical output size back
/// to physical pixels, cropping the buffer to `whole` for 1:1 scanout.
fn direct_source_rect(
    geometry: Rectangle<i32, Physical>,
    whole: Rectangle<i32, Physical>,
    src: Rectangle<f64, Buffer>,
    buffer: Size<i32, Buffer>,
    turn: Transform,
) -> Option<[u64; 4]> {
    let full = Rectangle::from_size(buffer.to_f64());
    let cropped_by_one = geometry == whole
        && src.loc.x >= 0.0
        && src.loc.y >= 0.0
        && src.size.w > 0.0
        && src.size.h > 0.0
        && src.loc.x + src.size.w <= f64::from(buffer.w)
        && src.loc.y + src.size.h <= f64::from(buffer.h)
        && f64::from(buffer.w) - src.size.w <= 1.0
        && f64::from(buffer.h) - src.size.h <= 1.0;
    if (src != full && !cropped_by_one)
        || buffer.w <= 0
        || buffer.h <= 0
        || geometry.loc != Point::from((0, 0))
        || !geometry.contains_rect(whole)
        || geometry.size.w > whole.size.w + 1
        || geometry.size.h > whole.size.h + 1
    {
        return None;
    }
    let fixed = |value: f64| (value * 65536.0).round().max(0.0) as u64;
    if geometry == whole {
        return Some([
            fixed(src.loc.x),
            fixed(src.loc.y),
            fixed(src.size.w),
            fixed(src.size.h),
        ]);
    }
    let geom_in_buf = turn.invert().transform_size(geometry.size);
    let visible = turn.invert().transform_rect_in(whole, &geometry.size);
    let scale_x = f64::from(buffer.w) / f64::from(geom_in_buf.w);
    let scale_y = f64::from(buffer.h) / f64::from(geom_in_buf.h);
    Some([
        fixed(f64::from(visible.loc.x) * scale_x),
        fixed(f64::from(visible.loc.y) * scale_y),
        fixed(f64::from(visible.size.w) * scale_x),
        fixed(f64::from(visible.size.h) * scale_y),
    ])
}

fn on_panel_area(
    area: Rectangle<i32, Physical>,
    turn: Transform,
    display: Size<i32, Physical>,
) -> Rectangle<i32, Physical> {
    let shown = turn.transform_size(display);
    turn.invert().transform_rect_in(area, &shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_plane_has_the_smallest_buffers_holding_the_cursor() {
        let sizes = cursor_sizes((512, 512));
        assert_eq!(sizes, [(64, 64), (128, 128), (256, 256), (512, 512)]);
        assert_eq!(cursor_sizes((64, 64)), [(64, 64)]);
        assert_eq!(cursor_sizes((256, 128)), [(64, 64), (256, 128)]);
        let area = |w, h| Size::<i32, Physical>::from((w, h));
        assert_eq!(
            cursor_size_for(&sizes, area(48, 48), Transform::_270),
            Some((64, 64))
        );
        assert_eq!(
            cursor_size_for(&sizes, area(65, 30), Transform::Normal),
            Some((128, 128))
        );
        assert_eq!(
            cursor_size_for(&sizes, area(600, 10), Transform::Normal),
            None
        );
        // A size the card turned down is left out.
        let kept = [(128, 128), (512, 512)];
        assert_eq!(
            cursor_size_for(&kept, area(48, 48), Transform::Normal),
            Some((128, 128))
        );
        // The card's own size, not square, held turned.
        let wide = [(256, 128)];
        assert_eq!(
            cursor_size_for(&wide, area(100, 200), Transform::_90),
            Some((256, 128))
        );
        assert_eq!(
            cursor_size_for(&wide, area(100, 200), Transform::Normal),
            None
        );
    }

    #[test]
    fn a_cursor_is_where_a_turned_display_shows_the_pixels_drawn_into_it() {
        let panel = Size::<i32, Physical>::from((1800, 2880));
        let side = Size::<i32, Physical>::from((64, 48));
        let turns = [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ];
        for turn in turns {
            let shown = turn.transform_size(panel);
            let drawn = turn.transform_size(side);
            for at in [(-6, -2), (0, 0), (700, 300), (shown.w - 10, shown.h - 5)] {
                let at = Point::<i32, Physical>::from(at);
                let placed = on_panel(at, drawn, turn, panel);
                for corner in [(0, 0), (drawn.w, 0), (0, drawn.h), (drawn.w, drawn.h)] {
                    let corner = Point::<i32, Physical>::from(corner);
                    let whole = turn.invert().transform_point_in(at + corner, &shown);
                    let within = turn.invert().transform_point_in(corner, &drawn);
                    assert_eq!(
                        whole,
                        placed + within,
                        "{turn:?} at {at:?}, corner {corner:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_window_on_a_plane_of_a_turned_display_is_where_the_panel_shows_it() {
        let panel = Size::<i32, Physical>::from((1800, 2880));
        // A 16:9 picture filling the width of the display, held landscape.
        let letterboxed = Rectangle::<i32, Physical>::new((0, 90).into(), (2880, 1620).into());
        for turn in [Transform::_90, Transform::_270] {
            assert_eq!(
                on_panel_area(letterboxed, turn, panel),
                Rectangle::new((90, 0).into(), (1620, 2880).into()),
                "{turn:?}"
            );
        }
        let window = Rectangle::<i32, Physical>::new((700, 300).into(), (640, 360).into());
        for turn in [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
        ] {
            let placed = on_panel_area(window, turn, panel);
            assert_eq!(placed.loc, on_panel(window.loc, window.size, turn, panel));
            assert_eq!(placed.size, turn.transform_size(window.size));
        }
    }

    #[test]
    fn a_cursor_on_a_display_not_turned_is_where_it_is_drawn() {
        let at = Point::<i32, Physical>::from((-6, 40));
        let side = Size::from((64, 64));
        assert_eq!(
            on_panel(at, side, Transform::Normal, Size::from((2880, 1800))),
            at
        );
    }

    #[test]
    fn direct_scanout_crops_fractional_scale_one_pixel_overshoot_for_1_to_1() {
        let whole_1440 = Rectangle::<i32, Physical>::from_size((2560, 1440).into());
        let buf_1440 = Size::<i32, Buffer>::from((2561, 1440));
        assert_eq!(
            direct_source_rect(
                Rectangle::from_size((2561, 1440).into()),
                whole_1440,
                Rectangle::from_size(buf_1440.to_f64()),
                buf_1440,
                Transform::Normal,
            ),
            Some([0, 0, 2560 << 16, 1440 << 16]),
            "2560x1440 @ 1.5 fractional overshoot must crop to 2560x1440"
        );

        let whole_2880 = Rectangle::<i32, Physical>::from_size((2880, 1800).into());
        let buf_2880_normal = Size::<i32, Buffer>::from((2881, 1801));
        assert_eq!(
            direct_source_rect(
                Rectangle::from_size((2881, 1801).into()),
                whole_2880,
                Rectangle::from_size(buf_2880_normal.to_f64()),
                buf_2880_normal,
                Transform::Normal,
            ),
            Some([0, 0, 2880 << 16, 1800 << 16]),
            "2880x1800 @ 1.75 unturned overshoot must crop to 2880x1800"
        );

        let buf_2880_turned = Size::<i32, Buffer>::from((1801, 2881));
        assert_eq!(
            direct_source_rect(
                Rectangle::from_size((2881, 1801).into()),
                whole_2880,
                Rectangle::from_size(buf_2880_turned.to_f64()),
                buf_2880_turned,
                Transform::_270,
            ),
            Some([1 << 16, 0, 1800 << 16, 2880 << 16]),
            "2880x1800 @ 1.75 turned 270 overshoot must crop the bottom row at bx=0"
        );

        // Exact match keeps scaled fullscreen buffers working unchanged.
        let buf_720 = Size::<i32, Buffer>::from((1280, 720));
        assert_eq!(
            direct_source_rect(
                whole_1440,
                whole_1440,
                Rectangle::from_size(buf_720.to_f64()),
                buf_720,
                Transform::Normal,
            ),
            Some([0, 0, 1280 << 16, 720 << 16]),
        );

        // Larger overshoot, offset origin, undersized geometry, or cropped src are rejected.
        assert_eq!(
            direct_source_rect(
                Rectangle::from_size((2562, 1440).into()),
                whole_1440,
                Rectangle::from_size((2562.0, 1440.0).into()),
                (2562, 1440).into(),
                Transform::Normal,
            ),
            None
        );
        assert_eq!(
            direct_source_rect(
                Rectangle::new((1, 0).into(), (2560, 1440).into()),
                whole_1440,
                Rectangle::from_size((2560.0, 1440.0).into()),
                (2560, 1440).into(),
                Transform::Normal,
            ),
            None
        );
        assert_eq!(
            direct_source_rect(
                Rectangle::from_size((2559, 1440).into()),
                whole_1440,
                Rectangle::from_size((2559.0, 1440.0).into()),
                (2559, 1440).into(),
                Transform::Normal,
            ),
            None
        );
    }

    #[test]
    fn vrr_transition_resets_async_flip_refusal() {
        let fixed = Signal::default();
        let mut variable = fixed.clone();
        variable.vrr = true;
        assert!(!fixed.resets_async_refusal(&fixed));
        assert!(variable.resets_async_refusal(&fixed));
        assert!(fixed.resets_async_refusal(&variable));
    }

    #[test]
    fn transient_kms_errors_are_not_treated_as_permanent_refusals() {
        let call = |errno| KmsError::Call("checking", std::io::Error::from_raw_os_error(errno));
        assert!(is_transient_kms_error(&call(libc::EBUSY)));
        assert!(is_transient_kms_error(&call(libc::EAGAIN)));
        assert!(is_transient_kms_error(&call(libc::EINTR)));
        assert!(is_transient_kms_error(&call(libc::ENOMEM)));
        assert!(!is_transient_kms_error(&call(libc::EINVAL)));
        assert!(!is_transient_kms_error(&call(libc::ENOSPC)));
        assert!(!is_transient_kms_error(&KmsError::Missing("modifier")));
    }

    #[test]
    fn direct_scanout_accepts_pre_cropped_one_pixel_overshoot_source() {
        let whole_2880 = Rectangle::<i32, Physical>::from_size((2880, 1800).into());
        let buf = Size::<i32, Buffer>::from((2881, 1801));
        assert_eq!(
            direct_source_rect(
                whole_2880,
                whole_2880,
                Rectangle::from_size((2880.0, 1800.0).into()),
                buf,
                Transform::Normal,
            ),
            Some([0, 0, 2880 << 16, 1800 << 16]),
        );
        assert_eq!(
            direct_source_rect(
                whole_2880,
                whole_2880,
                Rectangle::from_size((2878.0, 1800.0).into()),
                buf,
                Transform::Normal,
            ),
            None,
        );
    }

    #[test]
    fn atomic_test_only_is_skipped_only_when_proven_layout_is_unchanged() {
        let steady = LayoutCheck {
            proven: true,
            failing: false,
            modeset: false,
            cursor_changed: false,
            overlays_changed: false,
            signal_same: true,
            immediate_same: true,
            primary_proven: true,
        };
        assert!(steady.can_skip());
        assert!(
            !(LayoutCheck {
                proven: false,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                failing: true,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                modeset: true,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                cursor_changed: true,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                overlays_changed: true,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                signal_same: false,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                immediate_same: false,
                ..steady
            })
            .can_skip()
        );
        assert!(
            !(LayoutCheck {
                primary_proven: false,
                ..steady
            })
            .can_skip()
        );
    }

    #[test]
    fn unheld_cursor_commit_records_timestamp_only_when_shown_and_moved() {
        let at = Instant::now();
        assert_eq!(unheld_cursor_moved(true, true, true, at), Some(at));
        assert_eq!(unheld_cursor_moved(false, true, true, at), None);
        assert_eq!(unheld_cursor_moved(true, false, true, at), None);
        assert_eq!(unheld_cursor_moved(true, true, false, at), None);
    }

    #[test]
    fn pending_failure_action_classifies_transient_async_direct_and_layout_errors() {
        let make = |primary_only, immediate| Pending {
            at: Instant::now(),
            what: String::new(),
            fences: Vec::new(),
            serial: 1,
            primary_only,
            immediate,
        };
        let busy = KmsError::Call("commit", std::io::Error::from_raw_os_error(libc::EBUSY));
        let invalid = KmsError::Call("commit", std::io::Error::from_raw_os_error(libc::EINVAL));

        assert_eq!(
            make(true, true).failure_action(&busy),
            FailureAction::Transient
        );
        assert_eq!(
            make(true, false).failure_action(&busy),
            FailureAction::Transient
        );
        assert_eq!(
            make(true, true).failure_action(&invalid),
            FailureAction::RefuseAsync
        );
        assert_eq!(
            make(true, false).failure_action(&invalid),
            FailureAction::RefuseDirect
        );
        assert_eq!(
            make(false, false).failure_action(&invalid),
            FailureAction::RetryLayout
        );
    }
}
