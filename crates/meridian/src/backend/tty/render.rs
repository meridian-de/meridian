use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use meridian_kms as kms;
use tracing::warn;

use super::super::{
    Asked, Pointing,
    flip_log::{Flip, FlipLog},
    gpu::Gpu,
};
use super::{
    Tty, fourccs_for,
    pacing::{Lead, Wake, drawn_for, shown_at},
    picture::{Picture, drew},
    schedule::{ahead_of, lead_of},
    screen::{Drawing, Screen},
    virtual_display::Queued,
};
use crate::{outputs::Output, performance::Draws, state::Shell, window::WindowId};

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

impl Tty {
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

pub(super) fn select_frame_elements(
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

pub(super) fn target_show_time(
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
    game: Option<(WindowId, u64)>,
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
