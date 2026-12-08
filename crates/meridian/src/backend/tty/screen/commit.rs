use std::{
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    rc::Rc,
    time::Instant,
};

use meridian_kms::{Commit, Device, KmsError, Request, drm::control::framebuffer};
use meridian_vulkan as vulkan;

use super::{
    super::{
        super::gpu::want_signalled_by,
        committer::Hold,
        overlay::{Overlay, Zpos},
        pacing::{fence_deadline, vrr_fence_deadline},
        yuv,
    },
    CursorShown, LayoutCheck, Pending, Primary, Queued, Screen, Signal, raw,
};

impl Screen {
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

    pub(super) fn modeset(&self) -> bool {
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

    pub(super) fn commit(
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

    pub(super) fn build(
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
}
