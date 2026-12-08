use std::time::Instant;

use meridian_kms::{Device, KmsError, Swapchain};
use meridian_vulkan::{self as vulkan, Texture};
use tracing::warn;

use super::{
    super::{
        super::{flip_log::Flip, gpu::Gpu},
        overlay::Overlay,
        picture,
    },
    Ahead, Drawing, Primary, Queued, Screen,
    swapchain::copied,
};
use crate::{
    geometry::{Physical, Size, Transform},
    outputs::Output,
    render::OutputElement,
    scene::{self, Drawn},
    window::WindowId,
};

impl Screen {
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

    fn handle_queue_error(&mut self, slot: usize, changed: bool, error: &KmsError) {
        let Some(swapchain) = &mut self.swapchain else {
            return;
        };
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
        logging: bool,
        drawing: Drawing,
    ) -> bool {
        let signal_changed = self.committed.as_ref() != Some(&self.wanted);
        let cursor_moves = self.moves_cursor(drawing.at);
        let overlays_changed = self.overlays.iter().any(Overlay::changed);
        // A client's buffer shown as it is gives way to the swapchain's.
        let from_client = self.direct_shown.is_some();
        let Some((slot, age)) = self.swapchain.as_ref().and_then(Swapchain::acquire) else {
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
        (self.areas, self.largest) = logging.then(|| picture::logged(&drawn)).unzip();
        let shows = changed || cursor_moves || overlays_changed || from_client;
        if !shows && !signal_changed {
            return false;
        }
        let ended = if changed {
            let Some(ended) =
                render_drawn(gpu, &self.output, &target, &drawn, size, transform, clear)
            else {
                self.damage.reset();
                return false;
            };
            (self.submitted, self.ticket) = (Some(Instant::now()), Some(ended.ticket()));
            Some(ended)
        } else {
            None
        };
        if changed
            && !copied(
                self.swapchain.as_mut(),
                &self.output,
                gpu,
                &target,
                slot,
                &drawn.damage,
            )
        {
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
        match committed {
            Ok(()) => {
                let Some(swapchain) = &mut self.swapchain else {
                    return false;
                };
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
                self.handle_queue_error(slot, changed, &error);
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
        let Some((slot, age)) = self.swapchain.as_ref().and_then(Swapchain::acquire) else {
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
        (self.areas, self.largest) = logging.then(|| picture::logged(&drawn)).unzip();
        let Some(ended) = render_drawn(gpu, &self.output, &target, &drawn, size, transform, clear)
        else {
            self.damage.reset();
            return false;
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
}

fn render_drawn(
    gpu: &mut Gpu,
    output: &Output,
    target: &Texture,
    drawn: &Drawn<'_, Texture>,
    size: Size<i32, Physical>,
    transform: Transform,
    clear: [f32; 4],
) -> Option<vulkan::Ended> {
    let (width, height) = target.size();
    let rendered = gpu
        .renderer
        .frame(target, (width, height))
        .and_then(|mut frame| {
            scene::draw(&mut frame, drawn, size, transform, clear)?;
            frame.finish()
        });
    match rendered {
        Ok(ended) => Some(ended),
        Err(error) => {
            if !error.is_device_lost() {
                warn!("{} could not be drawn: {error}", output.name());
            }
            None
        }
    }
}
