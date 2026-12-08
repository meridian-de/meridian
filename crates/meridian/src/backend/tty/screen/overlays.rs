use meridian_kms::{Commit, Device, Request};

use super::{
    super::{
        overlay::{OnPlane, Overlay},
        yuv,
    },
    OPAQUE_FOURCCS, Screen, on_panel_area,
};
use crate::{
    geometry::{Physical, Rectangle, Size},
    render::{OutputElement, target::Target},
    scene::{self, Draw, Id},
};

impl Screen {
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
}
