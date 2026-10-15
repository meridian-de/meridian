//! A display driven through a CRTC of its own: the frames drawn for it
//! into a swapchain and queued to its primary plane, the signal it is sent
//! beyond them, and when it showed what.

use std::{
    os::fd::AsRawFd,
    time::{Duration, Instant},
};

use meridian_kms::{
    Commit, Connector, Crtc, Device, Format, KmsError, MOD_INVALID, MOD_LINEAR, Plane, Request,
    Swapchain, drm::control::Mode,
};
use meridian_vulkan::{self as vulkan, Texture};
use smithay::{
    backend::allocator::{Fourcc, Modifier, format::FormatSet},
    desktop::utils::OutputPresentationFeedback,
    output::Output,
    utils::{Physical, Point, Rectangle, Size, Transform},
    wayland::{dmabuf::DmabufFeedback, presentation::Refresh},
};
use tracing::warn;

use super::{
    super::{
        flip_log::Flip,
        gpu::{Capture, Gpu},
        rhythm::Rhythm,
        signal::{HdrInfo, OutputMetadata},
    },
    picture::{Picture, unchanged},
};
use crate::{
    color::Description,
    outputs::gamma::Ramps,
    render::{OutputElement, Painted, glass::Panes, target::Target},
    scene::{self, Tracker},
    state::{FRAME, refresh_period},
    window::WindowId,
};

const AR24: u32 = u32::from_le_bytes(*b"AR24");

/// Under VRR every queued frame starts a refresh, so another client's change
/// waits up to this long for the game's next frame instead of breaking its
/// pace.
const GAME_HOLD: Duration = Duration::from_millis(33);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorShown {
    Unknown,
    Off,
    At(usize, Point<i32, Physical>),
}

pub(super) struct CursorPlane {
    pub plane: Plane,
    swapchain: Swapchain,
    targets: Vec<Texture>,
    images: Vec<Vec<OutputElement>>,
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
    swapchain: Option<Swapchain>,
    retired: Option<Swapchain>,
    targets: Vec<Option<Texture>>,
    damage: Tracker<Texture>,
    refused: Vec<Format>,
    proven: bool,
    failing: bool,
    /// The cursor's own plane, where it has one.
    pub cursor: Option<CursorPlane>,
    wanted_cursor: CursorShown,
    committed_cursor: CursorShown,
    pub wanted: Signal,
    committed: Option<Signal>,
    /// A frame is waiting for the display to show it.
    pub queued: bool,
    /// What clients asked to hear of that frame, told once it is shown.
    pub feedback: Option<OutputPresentationFeedback>,
    /// The buffers a window covering the display is best handed over in:
    /// those its primary plane shows as they are first.
    pub scanout: Option<DmabufFeedback>,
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
    pub panes: Panes,
    /// The window covering the display in front as the last frame was
    /// queued, and how many frames it had drawn.
    pub game: Option<(WindowId, u64)>,
    pub queued_at: Instant,
    /// How the last frame queued came to be.
    pub flip: Flip,
    /// Why what changed waits for a later frame, while it does.
    pub hold: Option<&'static str>,
    /// The queued frame carries a new frame of the covering window.
    pub queued_game: bool,
    /// The last frame queued.
    pub picture: Picture,
    /// The refresh the last frame was drawn or held for, whether or not it
    /// changed anything.
    pub drawn_for: Option<Instant>,
    /// When the display last refreshed, and the refresh's sequence where
    /// its event said.
    pub refreshed: Instant,
    pub sequence: Option<u64>,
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
    ) -> Self {
        let now = Instant::now();
        Self {
            output,
            modes: connector.modes.clone(),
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
            wanted_cursor: CursorShown::Off,
            committed_cursor: CursorShown::Unknown,
            wanted: Signal {
                mode: Some(mode),
                ..Signal::default()
            },
            committed: None,
            queued: false,
            feedback: None,
            scanout: None,
            dark: false,
            gamma: None,
            ten_bit: None,
            hdr: None,
            target: Target::SDR,
            captures: Vec::new(),
            panes: Panes::default(),
            game: None,
            queued_at: now,
            flip: Flip::new(now),
            hold: None,
            queued_game: false,
            picture: Picture::default(),
            drawn_for: None,
            refreshed: now,
            sequence: None,
            rhythm: Rhythm::default(),
            longest,
        }
    }

    pub fn hdr_on(&self) -> bool {
        self.hdr.as_ref().is_some_and(|hdr| hdr.on)
    }

    /// Whether its refresh rate follows what is drawn, as last committed.
    pub fn following(&self) -> bool {
        self.committed.as_ref().is_some_and(|signal| signal.vrr)
    }

    pub fn refresh(&self) -> Refresh {
        let period = refresh_period(&self.output).unwrap_or(FRAME);
        if self.following() {
            Refresh::Variable(period)
        } else {
            Refresh::fixed(period)
        }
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
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.forget_contents();
        }
    }

    /// Lets go of the frame queued, which the display will not show.
    pub fn forget_queued(&mut self) {
        self.queued = false;
        self.queued_game = false;
        self.feedback = None;
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.forget_queued();
        }
    }

    /// Another session had the display: what is committed and shown is not
    /// known, and set again in full with the next frame.
    pub fn taken_back(&mut self) {
        self.forget_queued();
        self.committed = None;
        self.committed_cursor = CursorShown::Unknown;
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
        let Some(swapchain) = &mut self.swapchain else {
            return;
        };
        swapchain.shown();
        if let Some(cursor) = &mut self.cursor {
            cursor.swapchain.shown();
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
                self.targets = targets;
                self.damage.reset();
                self.proven = false;
                return Ok(());
            }
        }
        Err(last.unwrap_or_else(|| {
            anyhow::anyhow!("{} has no format to be shown in", self.output.name())
        }))
    }

    fn takes(&self, device: &Device, swapchain: &Swapchain) -> bool {
        let mut request = Request::new();
        let Ok(_blobs) = self.build(&mut request, device, swapchain, Some(0), None, None) else {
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

    /// Draws what changed into a free buffer and queues it, with what
    /// changed of the signal and of the cursor on its plane; whether what
    /// the display shows changes.
    pub fn queue(
        &mut self,
        gpu: &mut Gpu,
        device: &Device,
        elements: Vec<OutputElement>,
        clear: [f32; 4],
    ) -> bool {
        let signal_changed = self.committed.as_ref() != Some(&self.wanted);
        let cursor_changed = self.cursor.is_some() && self.committed_cursor != self.wanted_cursor;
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
        let drawn = self.damage.frame(elements, size, age, clear);
        let changed = !drawn.is_empty();
        if !changed && !signal_changed && !cursor_changed {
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
                Ok(ended) => Some(ended),
                Err(error) => {
                    warn!("{} could not be drawn: {error}", self.output.name());
                    self.damage.reset();
                    return false;
                }
            }
        } else {
            None
        };
        let modeset = self
            .committed
            .as_ref()
            .is_none_or(|committed| self.wanted.modeset_from(committed));
        // The primary plane flips to a frame that changed, or to set the
        // display up: then what the buffer holds is the last frame, whole.
        let primary = (changed || modeset).then_some(slot);
        let mut request = Request::new();
        let fence = ended.as_ref().and_then(vulkan::Ended::sync_file);
        let built = self
            .build(
                &mut request,
                device,
                swapchain,
                primary,
                fence.map(|fd| fd.as_raw_fd()),
                self.committed.as_ref().filter(|_| !modeset),
            )
            .and_then(|blobs| {
                self.build_cursor(&mut request, modeset)?;
                Ok(blobs)
            });
        let committed = built.and_then(|_blobs| {
            device.commit(
                &request,
                Commit {
                    modeset,
                    nonblocking: true,
                    immediate: false,
                },
            )
        });
        let Some(swapchain) = &mut self.swapchain else {
            return false;
        };
        match committed {
            Ok(()) => {
                if let Some(slot) = primary {
                    swapchain.queue(slot);
                }
                self.cursor_queued();
                self.committed = Some(self.wanted.clone());
                self.queued = true;
                self.proven = true;
                self.failing = false;
                changed || cursor_changed
            }
            Err(error) => {
                if changed {
                    swapchain.drawn(slot);
                }
                if !std::mem::replace(&mut self.failing, true) {
                    warn!("{} did not take its frame: {error}", self.output.name());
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

    /// Takes up `plane` for the cursor, in buffers of the size the card
    /// says, where the plane and the GPU both take linear ARGB8888.
    pub fn take_cursor_plane(&mut self, device: &Device, gpu: &mut Gpu, plane: Plane) {
        let format = Format {
            fourcc: AR24,
            modifier: MOD_LINEAR,
        };
        if !plane.takes(format) || !renders(&gpu.render_formats(), format) {
            return;
        }
        let made = Swapchain::new(device, device.caps().cursor, AR24, Some(&[MOD_LINEAR]))
            .map_err(anyhow::Error::new)
            .and_then(|swapchain| Ok((import_all(gpu, &swapchain)?, swapchain)));
        let (targets, swapchain) = match made {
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
            images: vec![Vec::new(); swapchain.len()],
            targets: targets.into_iter().flatten().collect(),
            swapchain,
            fence: None,
        });
    }

    /// Puts the cursor `painted` shows on its plane where it can go there:
    /// in SDR, on a display not turned, fitting the plane's buffers.
    /// Whether it did, for the rest to be drawn without it.
    pub fn place_cursor(&mut self, gpu: &mut Gpu, painted: &Painted) -> bool {
        self.wanted_cursor = CursorShown::Off;
        let shown = &painted.elements[painted.cursor.clone()];
        if shown.is_empty()
            || self.target != Target::SDR
            || self.output.current_transform() != Transform::Normal
        {
            return false;
        }
        let Some(cursor) = &mut self.cursor else {
            return false;
        };
        let Some(area) = shown
            .iter()
            .map(|element| element.geometry)
            .reduce(Rectangle::merge)
        else {
            return false;
        };
        let (width, height) = cursor.swapchain.size();
        if area.size.w > width.cast_signed() || area.size.h > height.cast_signed() {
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
            // Drawn from the elements as painted, which keep the
            // buffers they show until the GPU is done with them.
            let drawn = scene::draw_into(
                &mut gpu.renderer,
                &cursor.targets[slot],
                shown
                    .iter()
                    .map(|element| element.clone().moved(origin))
                    .collect(),
                Size::from((width.cast_signed(), height.cast_signed())),
                Transform::Normal,
                [0.0; 4],
            );
            match drawn {
                Ok(ended) => cursor.fence = Some(ended),
                Err(error) => {
                    warn!("the cursor could not be drawn: {error}");
                    return false;
                }
            }
            cursor.images[slot] = image;
            slot
        };
        self.wanted_cursor = CursorShown::At(slot, area.loc);
        true
    }

    fn build_cursor(&self, request: &mut Request, all: bool) -> Result<(), KmsError> {
        let Some(cursor) = &self.cursor else {
            return Ok(());
        };
        if !all && self.committed_cursor == self.wanted_cursor {
            return Ok(());
        }
        let (plane, props) = (cursor.plane.handle, &cursor.plane.props);
        let CursorShown::At(slot, at) = self.wanted_cursor else {
            request.set(plane, props, "FB_ID", 0)?;
            return request.set(plane, props, "CRTC_ID", 0);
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
        if let Some(fence) = cursor.fence.as_ref().and_then(vulkan::Ended::sync_file)
            && props.get("IN_FENCE_FD").is_some()
        {
            let fd = fence.as_raw_fd().cast_unsigned();
            request.set(plane, props, "IN_FENCE_FD", u64::from(fd))?;
        }
        Ok(())
    }

    fn build(
        &self,
        request: &mut Request,
        device: &Device,
        swapchain: &Swapchain,
        slot: Option<usize>,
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
        }
        blobs.extend(self.build_signal(request, device, before)?);
        let Some(slot) = slot else {
            return Ok(blobs);
        };
        let (plane, props) = (self.plane.handle, &self.plane.props);
        let (width, height) = swapchain.size();
        request.set(
            plane,
            props,
            "FB_ID",
            raw(swapchain.slot(slot).framebuffer()),
        )?;
        request.set(plane, props, "CRTC_ID", raw(crtc))?;
        request.set(plane, props, "SRC_X", 0)?;
        request.set(plane, props, "SRC_Y", 0)?;
        request.set(plane, props, "SRC_W", u64::from(width) << 16)?;
        request.set(plane, props, "SRC_H", u64::from(height) << 16)?;
        request.set(plane, props, "CRTC_X", 0)?;
        request.set(plane, props, "CRTC_Y", 0)?;
        request.set(plane, props, "CRTC_W", u64::from(width))?;
        request.set(plane, props, "CRTC_H", u64::from(height))?;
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
        let mut request = Request::new();
        let _blobs = self.build_signal(&mut request, device, Some(before))?;
        device.commit(&request, Commit::default())?;
        self.committed = Some(self.wanted.clone());
        Ok(())
    }

    /// Turns the display off: its CRTC, its connector and its planes.
    pub fn turn_off(&mut self, device: &Device) -> Result<(), KmsError> {
        let mut request = Request::new();
        let (crtc, crtc_props) = (self.crtc.handle, &self.crtc.props);
        request.set(self.connector.handle, &self.connector.props, "CRTC_ID", 0)?;
        request.set(crtc, crtc_props, "ACTIVE", 0)?;
        request.set(crtc, crtc_props, "MODE_ID", 0)?;
        let cursor = self.cursor.as_ref().map(|cursor| &cursor.plane);
        for plane in std::iter::once(&self.plane)
            .chain(&self.left_lit)
            .chain(cursor)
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

    /// The formats its primary plane scans out, as dmabuf feedback lists
    /// them.
    pub fn plane_formats(&self) -> FormatSet {
        self.plane
            .formats
            .iter()
            .filter_map(|format| {
                Some(smithay::backend::allocator::Format {
                    code: Fourcc::try_from(format.fourcc).ok()?,
                    modifier: Modifier::from(format.modifier),
                })
            })
            .collect()
    }

    /// Lets go of the framebuffer shown without taking it off the display,
    /// for whoever has it next to find it shown.
    pub fn leave_shown(&mut self) {
        if let Some(swapchain) = &mut self.swapchain {
            swapchain.leave_shown();
        }
    }
}

fn renders(drawn: &FormatSet, format: Format) -> bool {
    Fourcc::try_from(format.fourcc).is_ok_and(|code| {
        drawn.contains(&smithay::backend::allocator::Format {
            code,
            modifier: Modifier::from(format.modifier),
        })
    })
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
                },
                false,
                true,
            )?;
            Ok(Some(texture))
        })
        .collect()
}

fn raw(handle: impl Into<u32>) -> u64 {
    u64::from(handle.into())
}
