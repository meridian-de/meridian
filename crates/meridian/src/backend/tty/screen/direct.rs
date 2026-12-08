use std::{os::fd::AsFd, rc::Rc};

use meridian_kms::{Device, DmabufPlane, Framebuffer};

use super::{
    super::{overlay::Overlay, yuv},
    CachedFb, OPAQUE_FOURCCS, Primary, Scanned, Screen, is_transient_kms_error,
};
use crate::{
    dmabuf::Dmabuf,
    geometry::{Buffer, Physical, Point, Rectangle, Size, Transform},
    render::{OutputElement, target::Target},
    scene::{self, Draw},
};

impl Screen {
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

    /// A framebuffer of a client's dmabuf, made once and kept while the
    /// client cycles through its buffers; none where the card refuses it.
    pub(super) fn framebuffer_of(
        &mut self,
        device: &Device,
        dmabuf: &Dmabuf,
    ) -> Option<Rc<Framebuffer>> {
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
}

/// KMS 16.16 fixed-point `[src_x, src_y, src_w, src_h]` for direct scanout of
/// a fullscreen client buffer covering `whole`. Allows the 1 px right/bottom
/// overshoot produced by rounding a fractional-scale logical output size back
/// to physical pixels, cropping the buffer to `whole` for 1:1 scanout.
pub(super) fn direct_source_rect(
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
