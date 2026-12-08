//! Frames: when the next is due, drawing it, and telling clients what of
//! theirs it took and showed.

use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use wayland_server::protocol::wl_surface::WlSurface;

use super::{FRAME, State, refresh_period};
use crate::{
    backend::{Asked, Pointing},
    clock,
    layers::map_of,
    outputs::Output,
    performance::Session,
    presentation::{Presented, Refresh},
    protocols::presentation_time::wp_presentation_feedback::Kind as Shown,
    seat::pointer::PointerGrab,
    shell::output_area,
    window::{Window, WindowId},
};

// Five 4 MiB shared GPU blocks cover a first toolkit window's tiles, blur,
// shadow, and icons; meridian-vulkan further caps this to 1/128 of device VRAM.
const WARM_HEAP_BYTES: u64 = 20 << 20;
// Waits until the session rests idle and spaces each 4 MiB allocation so
// warming never collides with startup or active input.
const WARM_IDLE_STEP: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IdleWarming {
    enabled: bool,
    pending: bool,
    due: Option<Instant>,
}

impl IdleWarming {
    pub(super) fn new(enabled: bool, now: Instant) -> Self {
        Self {
            enabled,
            pending: enabled,
            due: enabled.then_some(now + WARM_IDLE_STEP),
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn arm(&mut self, now: Instant) {
        if !self.enabled {
            return;
        }
        self.pending = true;
        self.due = Some(now + WARM_IDLE_STEP);
    }

    pub(super) fn defer(&mut self, now: Instant) {
        if self.enabled && self.pending {
            self.due = Some(now + WARM_IDLE_STEP);
        }
    }

    pub(super) fn due(&self) -> Option<Instant> {
        if self.enabled && self.pending {
            self.due
        } else {
            None
        }
    }

    pub(super) fn ready(&self, now: Instant) -> bool {
        self.due().is_some_and(|at| at <= now)
    }

    pub(super) fn finish(&mut self) {
        self.pending = false;
        self.due = None;
    }
}

impl State {
    pub(crate) fn capture_output(&mut self, output: &Output, capture: crate::backend::Capture) {
        if self.backend.capture(output, capture, &self.shell) {
            self.queue_frame();
        }
    }

    pub(crate) fn queue_frame(&mut self) {
        let now = Instant::now();
        let due = self
            .frame_due(now)
            .unwrap_or(self.last_frame + self.refresh());
        self.frame_at(due);
        self.frame_asked = Some(self.frame_asked.map_or(now, |asked| asked.min(now)));
    }

    pub(super) fn frame_due(&self, now: Instant) -> Option<Instant> {
        let draws = self.shell.performance.draws(now);
        self.backend
            .frame_due(now, draws, self.cursor_only_expected())
    }

    /// Whether a cursor-plane-only flip may stay on `direct_lead`: cursor free
    /// to lead and nothing of the shell animating. Does not require
    /// `pointer_moved`, because held cursor commits queue the next frame
    /// before the next pointer event arrives.
    pub(crate) fn cursor_only_expected(&self) -> bool {
        self.cursor_leads() && !self.shell.animating()
    }

    pub(crate) fn frame_at(&mut self, at: Instant) {
        self.wake_frame_at(at);
        self.frame_asked = Some(self.frame_asked.map_or(at, |asked| asked.min(at)));
    }

    pub(crate) fn wake_frame_at(&mut self, at: Instant) {
        self.next_frame = Some(self.next_frame.map_or(at, |due| due.min(at)));
    }

    pub(crate) fn frame_queued(&self) -> bool {
        frame_asked_by(self.frame_asked, Instant::now())
    }

    pub(crate) fn refresh(&self) -> Duration {
        self.shell
            .outputs
            .iter()
            .filter_map(refresh_period)
            .min()
            .unwrap_or(FRAME)
    }

    fn keeps_moving(&self) -> bool {
        if self.backend.gpu().renderer.device_lost() {
            return false;
        }
        self.shell.animating()
            || self
                .shell
                .windows
                .iter()
                .any(|window| window.resize_configure)
            || self.shell.performance.panel.is_some()
            || self.shell.cursor.animated()
            || self.backend.gpu().renderer.running()
            || !self.waits.windows.is_empty()
            || !self.waits.idle.is_empty()
    }

    fn take_while_still(&mut self) {
        if self.still() && self.take_unfinished() {
            self.backend.waits_on_clients();
        }
        self.pointer_drawn = self.shell.pointer;
    }

    pub(crate) fn cursor_leads(&self) -> bool {
        self.seat.pointer.pressed().is_empty()
            && matches!(self.seat.pointer.grab(), None | Some(PointerGrab::Menus))
            && self.shell.drag_icon.is_none()
            && !self.seat.touch.holds_window()
    }

    pub(super) fn pointer_drawn_in_scene(&self) -> bool {
        if self.shell.pointer == self.pointer_drawn
            || matches!(
                self.shell.cursor.shown(),
                crate::cursor::CursorImage::Hidden
            )
        {
            return false;
        }
        let on_plane = |point| {
            self.output_of(point)
                .is_some_and(|output| self.backend.cursor_on_plane(output))
        };
        !(self.cursor_leads() && on_plane(self.shell.pointer) && on_plane(self.pointer_drawn))
    }

    fn still(&self) -> bool {
        !self.shell.animating()
            && !self.pointer_drawn_in_scene()
            && !matches!(
                self.seat.pointer.grab(),
                Some(PointerGrab::Move(_) | PointerGrab::Resize(_))
            )
            && !self.seat.touch.holds_window()
            && self.backend.gpu().renderer.waits_on_dmabufs()
    }

    /// Reads every GPU run that finished since the last frame, pairs each
    /// individually with pacing and performance by its timeline ticket, and
    /// logs its passes.
    fn take_gpu_time(&mut self) {
        let Some(runs) = self.backend.gpu_mut().renderer.take_gpu_runs() else {
            return;
        };
        for (ticket, took) in runs {
            if took.run.is_zero() {
                continue;
            }
            self.backend.gpu_took(ticket, took.run);
            self.shell.performance.gpu_run(ticket, took.run);
            self.backend.log_event(
                "gpu",
                format_args!(
                    "took={:.3} shaders={} passes={}",
                    took.run.as_secs_f64() * 1000.0,
                    passes_by(&took.passes, |pass| Some(pass.what.to_owned())),
                    passes_by(&took.passes, |pass| (pass.what != meridian_vulkan::UPLOADS)
                        .then(|| format!("{}x{}", pass.size.0, pass.size.1)))
                ),
            );
        }
    }

    pub(crate) fn frame(&mut self) {
        if self.backend.gpu().renderer.device_lost() && !self.recover_gpu() {
            self.next_frame = None;
            self.frame_asked = None;
            return;
        }
        let asked = Asked {
            first: self.frame_asked.take(),
            due: self.next_frame.take(),
        };
        let now = self.prepare_frame();
        let timing = self.release_timed_updates(now).wake;
        let pointer_moved = self.shell.pointer != self.pointer_drawn;
        let cursor_only = self.cursor_only_expected();
        self.take_while_still();
        let (later, again): (Vec<Output>, Vec<Option<Instant>>) = self
            .backend
            .left_for_later(
                now,
                self.shell.performance.draws(now),
                asked.first.is_some(),
                cursor_only,
            )
            .into_iter()
            .unzip();
        self.flush_resize_configures(&later);
        if self.backend.showing() {
            self.tell_taken(&later);
            self.flush();
        }
        let changed = self.render_frame(now, asked, pointer_moved, &later);
        // Not asked for: the frame is for what the displays left still owe.
        if let Some(due) = again.into_iter().flatten().min() {
            self.wake_frame_at(due);
        }
        let taking = self.finish_frame_outputs(now, &changed, &later);
        if self.release_due_updates(&taking) {
            self.queue_frame();
        }
        self.set_timed_wake(timing);
        // Before the toplevels, so a dock has the picture of a window
        // minimized before its handle says so.
        self.publish_dock();
        self.publish_toplevels();
        self.publish_workspaces();
        self.tell_changes();
        self.eis_windows_changed();
        self.resolve_waits();
        if self.keeps_moving() {
            self.queue_frame();
        }
        if let Some(show) = self.shell.next_show_at(now) {
            self.frame_at(show);
        }
        if let Some(idle) = self.next_idle() {
            self.wake_frame_at(idle);
        }
        if self.any_output_needs_frosted() {
            self.idle_warming.arm(now);
        } else if asked.first.is_some() || !changed.is_empty() {
            self.idle_warming.defer(now);
        }
        self.rest_still_pointer(now);
    }

    pub(super) fn warm_due(&self) -> Option<Instant> {
        if !self.backend.showing() || self.backend.gpu().renderer.device_lost() {
            return None;
        }
        self.idle_warming.due()
    }

    fn any_output_needs_frosted(&self) -> bool {
        if !self.idle_warming.enabled() {
            return false;
        }
        let frost = self.shell.desktop.glass;
        let renderer = &self.backend.gpu().renderer;
        self.shell
            .outputs
            .iter()
            .any(|output| crate::render::wallpaper::needs_frosted(renderer, output, frost))
    }

    fn warm_one_wallpaper(&mut self) -> Option<bool> {
        let frost = self.shell.desktop.glass;
        let outputs: Vec<Output> = self.shell.outputs.clone();
        let renderer = &mut self.backend.gpu_mut().renderer;
        for output in &outputs {
            match crate::render::wallpaper::warm_frosted(renderer, output, frost) {
                Ok(true) => {
                    if let Err(error) = renderer.flush()
                        && !error.is_device_lost()
                    {
                        tracing::warn!("could not flush warmed wallpaper blur: {error}");
                    }
                    return Some(true);
                }
                Ok(false) => {}
                Err(error) => {
                    if !error.is_device_lost() {
                        tracing::warn!("could not warm wallpaper blur: {error}");
                    }
                    return Some(false);
                }
            }
        }
        None
    }

    pub(super) fn step_idle_warming(&mut self, now: Instant) {
        if !self.idle_warming.ready(now)
            || !self.backend.showing()
            || self.backend.gpu().renderer.device_lost()
        {
            return;
        }
        if frame_imminent(self.frame_asked, self.next_frame, now) {
            self.idle_warming.defer(now);
            return;
        }
        self.backend.gpu_mut().renderer.cleanup();
        self.take_gpu_time();
        if self.keeps_moving() {
            self.idle_warming.defer(now);
            return;
        }
        if let Some(keep_going) = self.warm_one_wallpaper() {
            if keep_going {
                self.idle_warming.defer(now);
            } else {
                self.idle_warming.finish();
            }
            return;
        }
        match self
            .backend
            .gpu_mut()
            .renderer
            .warm_shared_block(WARM_HEAP_BYTES)
        {
            Ok(true) => self.idle_warming.defer(now),
            Ok(false) => self.idle_warming.finish(),
            Err(error) => {
                if !error.is_device_lost() {
                    tracing::warn!("could not warm GPU image memory: {error}");
                }
                self.idle_warming.finish();
            }
        }
    }

    fn prepare_frame(&mut self) -> Instant {
        self.carry_window();
        self.repick();
        self.shell.find_covering();
        self.tell_covered_layers();
        let now = Instant::now();
        self.last_frame = advance_frame_grid(self.last_frame, now, self.refresh());
        let scale = self
            .shell
            .outputs
            .iter()
            .map(Output::current_scale)
            .fold(1.0, f64::max);
        self.shell.cursor.set_scale(scale);
        if let Some(again) = self.follow_refresh_rates(now) {
            self.wake_frame_at(again);
        }
        self.attach_dialogs();
        self.shell.dim_blocked(now);
        self.answer_titlebar_buttons(now);
        self.draw_switcher();
        self.draw_overview();
        self.follow_held_rotation();
        self.lift_curtain(now);
        let dark = self.shell.desktop.look.dark;
        let (gpu, clients) = (self.backend.gpu(), &self.clients);
        let windows = self.shell.windows.len();
        self.shell
            .performance
            .write(&self.shell.typesetter, now, dark, || Session {
                renderer: gpu.describe(),
                up: now.saturating_duration_since(self.started),
                windows,
                clients: clients.load(Ordering::Relaxed),
            });
        now
    }

    fn render_frame(
        &mut self,
        now: Instant,
        asked: Asked,
        pointer_moved: bool,
        later: &[Output],
    ) -> Vec<Output> {
        let started = Instant::now();
        self.backend.gpu_mut().cleanup();
        self.take_pending_reshapes();
        let captured = self.captured_outputs();
        self.backend.captured(&captured);
        let pointing = Pointing {
            leads: self.cursor_leads(),
            moved: pointer_moved,
        };
        let resampled = self.resample_drag(now);
        let changed = self
            .backend
            .render(&mut self.shell, now, asked, pointing, later);
        self.put_back_drag(resampled);
        if let Err(error) = self.backend.gpu_mut().renderer.flush()
            && !error.is_device_lost()
        {
            tracing::warn!("the GPU did not take the frame's work: {error}");
        }
        if self.backend.gpu().renderer.device_lost() {
            self.recover_gpu();
        }
        let ended = Instant::now();
        let ticket = self.backend.take_ticket();
        self.shell
            .performance
            .drawn(started, ended, !changed.is_empty(), ticket);
        self.take_gpu_time();
        if let Some(held) = self.backend.take_held() {
            self.frame_at(held);
        }
        changed
    }

    fn finish_frame_outputs(
        &mut self,
        now: Instant,
        changed: &[Output],
        later: &[Output],
    ) -> Vec<Output> {
        let slid = self.shell.workspaces.finish_slides(now);
        if slid {
            self.tidy_workspaces();
        }
        self.captures_changed();
        self.outputs_drawn(changed);
        self.lock_drawn();
        self.tell_idle();
        self.shell.finish_animations(now);
        self.settle_canvases(now);
        let showing = self.backend.showing();
        let live = showing && self.draw_live_pictures();
        self.tell_outputs();
        self.tell_colors();
        self.tell_x11();
        // A display still to show an earlier frame lets its clients draw
        // once it has, at its own pace, and one left to its own deadline
        // once it draws.
        let taking: Vec<Output> = self
            .shell
            .outputs
            .iter()
            .filter(|output| {
                changed.contains(output)
                    || !self.backend.awaits_frame_on(output) && !later.contains(output)
            })
            .cloned()
            .collect();
        let next = if showing {
            let hidden = self.tell_drawn(live, &taking);
            self.tell_x11_menus_drawn(&taking);
            let next = self.tell_hidden(&hidden);
            self.out_of_sight = hidden;
            next
        } else {
            self.tell_unseen()
        };
        if let Some(next) = next {
            self.wake_frame_at(next);
        }
        self.tell_buffer_preferences();
        taking
    }

    pub(crate) fn frame_early(&mut self, input: bool) {
        if self.early_frame || !self.backend.refreshes() {
            return;
        }
        self.early_frame = true;
        self.loop_handle.insert_idle(move |state| {
            state.early_frame = false;
            let due = !input || {
                state.queue_frame();
                state.next_frame.is_some_and(|due| due <= Instant::now())
            };
            let draws = state.shell.performance.draws(Instant::now());
            if state.backend.takes_frame(draws) && due {
                // Input and replies reach clients before the frame is drawn.
                state.flush();
                state.frame();
            }
        });
    }

    fn flush_resize_configures(&mut self, later: &[Output]) {
        if !self
            .shell
            .windows
            .iter()
            .any(|window| window.resize_configure)
        {
            return;
        }
        let draws = self.shell.performance.draws(Instant::now());
        let showing = self.backend.showing();
        let due: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.resize_configure)
            .filter(|window| {
                !showing
                    || self.home_of(window).is_none_or(|output| {
                        !later.contains(&output)
                            && (!self.backend.awaits_frame_on(&output)
                                || self.backend.draws_ahead_on(&output, draws))
                    })
            })
            .map(|window| window.id)
            .collect();
        for id in due {
            if let Some(window) = self.shell.window_mut(id) {
                window.resize_configure = false;
                window.configure();
            }
        }
    }

    fn tell_taken(&mut self, later: &[Output]) {
        let draws = self.shell.performance.draws(Instant::now());
        let taking: Vec<Output> = self
            .shell
            .outputs
            .iter()
            .filter(|output| {
                !later.contains(output)
                    && (!self.backend.awaits_frame_on(output)
                        || self.backend.draws_ahead_on(output, draws))
            })
            .cloned()
            .collect();
        let times: Vec<(Output, Duration)> = taking
            .into_iter()
            .map(|output| {
                let time = self.callback_time(&output);
                (output, time)
            })
            .collect();
        let time_on = |output: &Output| {
            times
                .iter()
                .find(|(taking, _)| taking == output)
                .map(|&(_, time)| time)
        };
        let (told, _) = self.told_windows(false);
        for (window, home) in &told {
            if let Some(time) = home.as_ref().and_then(time_on) {
                window.send_frame(time);
            }
        }
        for (output, time) in &times {
            for surface in self.output_surfaces(output) {
                crate::scene::frame_done(&surface, *time);
            }
        }
        let time = times.first().map_or_else(clock::now, |&(_, time)| time);
        for surface in self.pointer_surfaces() {
            crate::scene::frame_done(surface, time);
        }
    }

    fn told_windows(&self, live: bool) -> (Vec<(&Window, Option<Output>)>, Vec<WindowId>) {
        let pictured = self
            .shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active);
        let (told, hidden): (Vec<&Window>, Vec<&Window>) = self
            .shell
            .windows
            .iter()
            .filter(|window| window.mapped && !(live && window.minimized))
            .partition(|window| {
                self.shell.shows(window) && !self.shell.covered(window) && self.on_lit(window)
                    || pictured && window.shown()
                    || self.captured(window.id)
            });
        let hidden = hidden.iter().map(|window| window.id).collect();
        let first = self.shell.outputs.first();
        let told = told
            .into_iter()
            .map(|window| (window, self.home_of(window).or_else(|| first.cloned())))
            .collect();
        (told, hidden)
    }

    fn on_lit(&self, window: &Window) -> bool {
        let frame = window.frame();
        self.shell.unlit.is_empty()
            || self
                .shell
                .outputs
                .iter()
                .any(|output| self.lit(output) && frame.overlaps(output_area(output)))
    }

    fn output_surfaces(&self, output: &Output) -> Vec<WlSurface> {
        let mut surfaces = Vec::new();
        for layer in map_of(output).layers() {
            surfaces.push(layer.wl_surface().clone());
            surfaces.extend(
                crate::xdg::popups_of(layer.wl_surface())
                    .into_iter()
                    .map(|(popup, _)| popup.wl_surface().clone()),
            );
        }
        surfaces.extend(
            self.shell
                .locked
                .as_ref()
                .and_then(|locked| locked.surface_on(output))
                .cloned(),
        );
        surfaces
    }

    fn pointer_surfaces(&self) -> impl Iterator<Item = &WlSurface> {
        let icon = self.shell.drag_icon.as_ref().map(|icon| &icon.surface);
        let cursor = match &self.shell.cursor.status {
            crate::cursor::CursorImage::Surface(surface) => Some(surface),
            _ => None,
        };
        let method = self
            .shell
            .text_input
            .popups()
            .iter()
            .map(|popup| &popup.surface);
        icon.into_iter().chain(cursor).chain(method)
    }

    fn tell_drawn(&mut self, live: bool, taking: &[Output]) -> Vec<WindowId> {
        if live {
            let time = clock::now();
            for window in self
                .shell
                .windows
                .iter()
                .filter(|window| window.mapped && window.minimized)
            {
                window.send_frame(time);
            }
        }
        let (told, hidden) = self.told_windows(live);
        let mut feedbacks = Vec::new();
        // Commits since a frame still waiting to be shown go with the next
        // one drawn there.
        for output in self
            .shell
            .outputs
            .iter()
            .filter(|output| taking.contains(output))
        {
            let mut feedback = Presented::new(output);
            if let Some(window) = self.shell.refresh_follows(output) {
                feedback.paced_by(window.wl_surface());
            }
            for (window, _) in told
                .iter()
                .filter(|(_, home)| home.as_ref() == Some(output))
            {
                window.take_presentation_feedback(&mut feedback);
            }
            for surface in self.output_surfaces(output) {
                feedback.take(&surface);
            }
            for surface in self.pointer_surfaces() {
                feedback.take(surface);
            }
            feedbacks.push((output.clone(), feedback));
        }
        for (output, feedback) in feedbacks {
            if let Some(feedback) = self.backend.hold_feedback(&output, feedback) {
                self.present_unchanged(&output, feedback);
            }
        }
        hidden
    }

    fn present_unchanged(&self, output: &Output, feedback: Presented) {
        let now = Instant::now();
        let clock = clock::now();
        let (time, refresh, sequence) = match self.backend.next_refresh(output, now) {
            Some((at, refresh, sequence)) => {
                (clock + at.saturating_duration_since(now), refresh, sequence)
            }
            None => (
                clock,
                Refresh::Fixed(refresh_period(output).unwrap_or(FRAME)),
                0,
            ),
        };
        feedback.presented(time, refresh, sequence, Shown::empty());
    }

    /// Preferred dmabuf feedback for `surface` right now: scanout tranches for
    /// a fullscreen-opening or front-covering window and its subsurfaces, and
    /// sampled tranches otherwise.
    pub(crate) fn preferred_dmabuf_feedback(
        &self,
        surface: &WlSurface,
    ) -> Option<&crate::dmabuf::Feedback> {
        let root = crate::pacing::root_of(surface);
        let window = self
            .shell
            .windows
            .iter()
            .find(|window| window.wl_surface() == &root)?;
        if let Some(output) = window.fullscreen_on.as_ref().filter(|_| !window.minimized)
            && (!window.mapped
                || self
                    .shell
                    .covering_in_front(output)
                    .is_some_and(|front| front.id == window.id))
        {
            return self
                .backend
                .dmabuf_feedback(output)
                .map(|(scanout, _)| scanout);
        }
        if let Some(output) = self.shell.outputs.iter().find(|output| {
            self.shell
                .covering_in_front(output)
                .is_some_and(|front| front.id == window.id)
        }) {
            return self
                .backend
                .dmabuf_feedback(output)
                .map(|(scanout, _)| scanout);
        }
        let output = self.home_of(window)?;
        self.backend
            .dmabuf_feedback(&output)
            .map(|(_, sampled)| sampled)
    }

    /// Sends updated dmabuf feedback ahead of a window configure so clients
    /// resizing into or out of fullscreen allocate matching modifiers at once.
    pub(crate) fn prefer_window_buffers(&self, id: WindowId) {
        if let Some(window) = self.shell.window(id)
            && !window.mapped
        {
            if let Some(feedback) = self.preferred_dmabuf_feedback(window.wl_surface()) {
                window.prefer_buffers(feedback);
            }
            return;
        }
        self.tell_buffer_preferences();
    }

    /// Tells the window covering a display in front to hand over buffers
    /// its plane shows as they are, so it is shown without being drawn
    /// again, and every other window those the GPU draws from.
    pub(super) fn tell_buffer_preferences(&self) {
        for output in &self.shell.outputs {
            let Some((scanout, sampled)) = self.backend.dmabuf_feedback(output) else {
                continue;
            };
            let front = self.shell.covering_in_front(output).map(|window| window.id);
            let area = output_area(output);
            for window in self
                .shell
                .windows
                .iter()
                .filter(|window| self.shell.shows(window) && window.frame().overlaps(area))
            {
                let feedback = if front == Some(window.id) {
                    scanout
                } else {
                    sampled
                };
                window.prefer_buffers(feedback);
            }
        }
    }
}

fn frame_asked_by(asked: Option<Instant>, now: Instant) -> bool {
    asked.is_some_and(|at| at <= now)
}

fn frame_imminent(frame_asked: Option<Instant>, next_frame: Option<Instant>, now: Instant) -> bool {
    frame_asked.is_some() || next_frame.is_some_and(|at| at < now + WARM_IDLE_STEP)
}

// Resets the fallback refresh grid after an idle gap so resuming from idle
// anchors a fresh phase at now while multi-refresh stalls stay locked.
const GRID_RESET_PERIODS: u128 = 8;

fn advance_frame_grid(last_frame: Instant, now: Instant, period: Duration) -> Instant {
    let period_ns = period.as_nanos();
    if period_ns == 0 {
        return now;
    }
    let elapsed = now.saturating_duration_since(last_frame);
    let steps = elapsed.as_nanos() / period_ns;
    if steps == 0 || steps >= GRID_RESET_PERIODS {
        return now;
    }
    let Some(advance) = steps
        .checked_mul(period_ns)
        .and_then(|ns| u64::try_from(ns).ok())
    else {
        return now;
    };
    last_frame + Duration::from_nanos(advance)
}

fn passes_by(
    passes: &[(meridian_vulkan::Pass, Duration)],
    key: impl Fn(&meridian_vulkan::Pass) -> Option<String>,
) -> String {
    let mut sums: Vec<(String, Duration, usize)> = Vec::new();
    for (pass, took) in passes {
        let Some(key) = key(pass) else {
            continue;
        };
        match sums.iter_mut().find(|(seen, ..)| *seen == key) {
            Some((_, total, count)) => {
                *total += *took;
                *count += 1;
            }
            None => sums.push((key, *took, 1)),
        }
    }
    sums.sort_by_key(|&(_, took, _)| std::cmp::Reverse(took));
    sums.iter()
        .map(|(key, took, count)| format!("{key}:{:.2}/{count}", took.as_secs_f64() * 1000.0))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_timers_do_not_count_as_queued_frame_requests() {
        let now = Instant::now();
        assert!(!frame_asked_by(None, now));
        assert!(!frame_asked_by(Some(now + Duration::from_secs(1)), now));
        assert!(frame_asked_by(Some(now), now));
        assert!(frame_asked_by(
            now.checked_sub(Duration::from_millis(2)),
            now
        ));
    }

    #[test]
    fn headless_frame_grid_does_not_drift_under_late_wakeups() {
        let period = Duration::from_nanos(1_000_000_000_000 / 144_000);
        let jitter = Duration::from_micros(400);
        let start = Instant::now();
        let mut last_frame = start;
        let mut woken = start;

        for _ in 0..100 {
            let due = last_frame + period;
            woken = due + jitter;
            last_frame = advance_frame_grid(last_frame, woken, period);
        }

        let elapsed = woken.duration_since(start);
        let expected = period * 100 + jitter;
        assert!(
            elapsed.abs_diff(expected) < Duration::from_micros(50),
            "100 frames drifted: elapsed {elapsed:?} vs expected {expected:?}"
        );

        let stalled_at = last_frame + period * 3 + Duration::from_millis(1);
        let after_stall = advance_frame_grid(last_frame, stalled_at, period);
        assert_eq!(after_stall, last_frame + period * 3);

        let after_idle = stalled_at + period * 20;
        assert_eq!(
            advance_frame_grid(after_stall, after_idle, period),
            after_idle
        );

        let early = after_idle + Duration::from_millis(1);
        assert_eq!(advance_frame_grid(after_idle, early, period), early);
    }

    #[test]
    fn idle_warming_schedules_defers_finishes_and_rearms() {
        let start = Instant::now();

        let mut disabled = IdleWarming::new(false, start);
        assert_eq!(disabled.due(), None);
        assert!(!disabled.ready(start + WARM_IDLE_STEP));
        disabled.arm(start);
        disabled.defer(start);
        assert_eq!(disabled.due(), None);

        let mut warming = IdleWarming::new(true, start);
        assert_eq!(warming.due(), Some(start + WARM_IDLE_STEP));
        assert!(!warming.ready(start + WARM_IDLE_STEP.saturating_sub(Duration::from_nanos(1))));
        assert!(warming.ready(start + WARM_IDLE_STEP));

        // An active frame pushes the next warm step out by a full quiet interval.
        let frame_at = start + Duration::from_millis(100);
        warming.defer(frame_at);
        assert!(!warming.ready(start + WARM_IDLE_STEP));
        assert!(warming.ready(frame_at + WARM_IDLE_STEP));

        // Finishing disarms the timer so subsequent frames do not wake it.
        warming.finish();
        assert_eq!(warming.due(), None);
        warming.defer(frame_at + WARM_IDLE_STEP);
        assert_eq!(warming.due(), None);

        // Wallpaper, glass, output, or GPU recovery events re-arm warming.
        let event_at = frame_at + Duration::from_secs(2);
        warming.arm(event_at);
        assert_eq!(warming.due(), Some(event_at + WARM_IDLE_STEP));
        assert!(warming.ready(event_at + WARM_IDLE_STEP));
    }

    #[test]
    fn frame_imminent_defers_only_for_asked_or_soon_frames() {
        let now = Instant::now();
        assert!(!frame_imminent(None, None, now));
        assert!(!frame_imminent(
            None,
            Some(now + Duration::from_secs(5)),
            now
        ));
        assert!(!frame_imminent(None, Some(now + WARM_IDLE_STEP), now));
        assert!(frame_imminent(
            None,
            Some(now + WARM_IDLE_STEP.saturating_sub(Duration::from_nanos(1))),
            now
        ));
        assert!(frame_imminent(Some(now), None, now));
        assert!(frame_imminent(
            Some(now + Duration::from_secs(10)),
            Some(now + Duration::from_secs(10)),
            now
        ));
    }
}
