use std::{
    os::fd::{AsRawFd, OwnedFd},
    sync::Arc,
    time::Instant,
};

use meridian_kms::{
    Commit, Device, Format, KmsError, MOD_LINEAR, Plane, Request, Swapchain, drm::control::crtc,
};
use meridian_vulkan::{self as vulkan, Texture};
use tracing::warn;

use super::{
    super::{
        super::gpu::Gpu,
        committer::Hold,
        overlay::{Overlay, Zpos},
        pacing::direct_lead,
        picture::unchanged,
    },
    AR24, CursorPlane, CursorShown, Screen, on_panel, raw, renders,
    swapchain::import_all,
};
use crate::{
    geometry::{Physical, Point, Rectangle, Size, Transform},
    render::{OutputElement, Painted, target::Target},
    scene,
};

impl Screen {
    pub(super) fn rebind_cursor_gpu(&mut self, gpu: &mut Gpu) {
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

    pub(super) fn cursor_changed(&self) -> bool {
        self.cursor.is_some() && self.committed_cursor != self.wanted_cursor
    }

    /// Whether the cursor is currently placed on its hardware plane.
    pub fn cursor_shown(&self) -> bool {
        matches!(self.wanted_cursor, CursorShown::At(..))
    }

    pub(super) fn hold_for(&self, shown: Instant, at_once: bool) -> Option<Hold> {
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

    pub(super) fn moves_cursor(&self, shown: Instant) -> bool {
        let changed = self.cursor.is_some() && self.committed_cursor != self.wanted_cursor;
        let follows = self.pointing.moved && self.hold_for(shown, self.modeset()).is_some();
        changed || follows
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

    pub(super) fn record_cursor_commit(&mut self, unheld: bool, cursor_changed: bool, at: Instant) {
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

    pub(super) fn cursor_off(&mut self, device: &Device) -> Result<(), KmsError> {
        self.commits.idle();
        let mut request = Request::new();
        self.build_cursor(&mut request, true)?;
        device.commit(&request, Commit::default())?;
        self.committed_cursor = CursorShown::Off;
        Ok(())
    }

    pub(super) fn cursor_queued(&mut self) {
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

    pub(super) fn build_cursor(
        &self,
        request: &mut Request,
        all: bool,
    ) -> Result<Option<OwnedFd>, KmsError> {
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
}

pub(super) fn cursor_sizes(cap: (u32, u32)) -> Vec<(u32, u32)> {
    let mut sizes: Vec<(u32, u32)> = std::iter::successors(Some(64), |side| Some(side * 2))
        .take_while(|&side| side < cap.0.min(cap.1))
        .map(|side| (side, side))
        .collect();
    sizes.push(cap);
    sizes
}

pub(super) fn cursor_size_for(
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
    crtc: crtc::Handle,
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

pub(super) fn unheld_cursor_moved(
    unheld: bool,
    cursor_changed: bool,
    cursor_shown: bool,
    at: Instant,
) -> Option<Instant> {
    (unheld && cursor_changed && cursor_shown).then_some(at)
}
