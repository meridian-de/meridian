use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use meridian_kms::Flip as KmsFlip;
use tracing::warn;

use super::super::rhythm::Rhythm;
use super::{
    committer::Failed,
    pacing::hitch,
    refresh,
    screen::{self, Screen},
    virtual_display::VirtualDisplay,
};
use crate::{
    clock, outputs::Output, presentation::Presented,
    protocols::presentation_time::wp_presentation_feedback::Kind, state::State,
};

impl State {
    pub(super) fn tty_failed(&mut self, failed: &Failed) {
        let Some(tty) = self.tty() else {
            return;
        };
        let Some(screen) = tty.screens.iter_mut().find(|screen| {
            screen.crtc.handle == failed.crtc
                && screen
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.serial == failed.serial)
        }) else {
            return;
        };
        warn!(
            "{} did not take its frame ({}): {}",
            screen.output.name(),
            screen
                .pending
                .as_ref()
                .map_or("", |pending| pending.what.as_str()),
            failed.error,
        );
        screen.commit_failed(&failed.error);
        self.queue_frame();
    }

    pub(super) fn tty_power_saver(&mut self, saving: bool) {
        let Some(tty) = self.tty() else {
            return;
        };
        if tty.power_saver == saving {
            return;
        }
        tty.power_saver = saving;
        meridian_realtime::set_power_saver(saving);
        self.tty_refresh_policy();
    }

    pub(crate) fn tty_refresh_policy(&mut self) {
        let idle_enabled = self.shell.desktop.idle_refresh_step_down;
        let now = Instant::now();
        let Some(tty) = self.tty() else {
            return;
        };
        let saving = tty.power_saver;
        let mut changed = false;
        for screen in &mut tty.screens {
            changed |= screen.apply_refresh_policy(&tty.device, saving, idle_enabled, now);
        }
        if changed {
            self.queue_frame();
        }
    }

    fn arm_tty_idle_refresh(&mut self, now: Instant) {
        let Some(tty) = self.tty() else {
            return;
        };
        let mut any_idle = false;
        for screen in &mut tty.screens {
            if !screen.queued && !screen.dark {
                screen.refresh_policy.note_idle(now);
                any_idle = true;
            }
        }
        if !any_idle || tty.idle_refresh_armed {
            return;
        }
        tty.idle_refresh_armed = true;
        let _ =
            tty.handle
                .insert_source(Timer::from_duration(refresh::IDLE_DWELL), |_, (), state| {
                    state.tty_idle_refresh();
                    TimeoutAction::Drop
                });
    }

    fn tty_idle_refresh(&mut self) {
        let idle_enabled = self.shell.desktop.idle_refresh_step_down;
        let animating = self.shell.animating();
        let now = Instant::now();
        let Some(tty) = self.tty() else {
            return;
        };
        tty.idle_refresh_armed = false;
        if !idle_enabled || animating {
            return;
        }
        let saving = tty.power_saver;
        let mut changed = false;
        let mut next_due: Option<Duration> = None;
        for screen in &mut tty.screens {
            if !screen.queued && !screen.dark {
                changed |= screen.apply_refresh_policy(&tty.device, saving, true, now);
                if let Some(remaining) = screen.refresh_policy.idle_remaining(now) {
                    next_due = Some(next_due.map_or(remaining, |best| best.min(remaining)));
                }
            }
        }
        if let Some(delay) = next_due {
            tty.idle_refresh_armed = true;
            let _ = tty
                .handle
                .insert_source(Timer::from_duration(delay), |_, (), state| {
                    state.tty_idle_refresh();
                    TimeoutAction::Drop
                });
        }
        if changed {
            self.queue_frame();
        }
    }

    pub(super) fn tty_flips(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        let flips = match tty.device.flips() {
            Ok(flips) => flips,
            Err(error) => {
                warn!("{error}");
                return;
            }
        };
        for flip in flips {
            self.tty_shown(flip);
        }
    }

    pub(super) fn virtual_ticked(&mut self, output: &Output) {
        let Some(tty) = self.tty() else {
            return;
        };
        let Some(tick) = tty
            .virtual_display_mut(output)
            .and_then(VirtualDisplay::ticked)
        else {
            return;
        };
        if let Some(log) = &mut tty.log
            && let Err(error) = log.write(
                &output.name(),
                tick.at,
                u32::try_from(tick.sequence).ok(),
                &tick.flip,
                false,
                tick.late,
            )
        {
            warn!("the pacing log stops: {error}");
            tty.log = None;
        }
        self.shell
            .performance
            .shown(tick.flip.ended, tick.at, tick.late, None);
        if self.frame_queued() {
            self.queue_frame();
        }
    }

    fn tty_shown(&mut self, flip: KmsFlip) {
        let Some(tty) = self.tty() else {
            return;
        };
        let monotonic = tty.device.caps().monotonic;
        let mut shown = None;
        if let Some(screen) = tty
            .screens
            .iter_mut()
            .find(|screen| screen.crtc.handle == flip.crtc)
        {
            if tty.log.is_some() {
                screen.flip.fenced = screen.pending.as_ref().and_then(screen::Pending::fenced);
            }
            if let (Some(ticket), Some(submitted), Some(drawn)) = (
                screen.flip.ticket,
                screen.flip.submitted,
                screen.pending.as_ref().and_then(screen::Pending::drawn),
            ) {
                tty.wake
                    .shown(ticket, submitted, drawn, screen.flip.unfinished);
            }
            let commit_at = screen
                .pending
                .as_ref()
                .map_or(screen.flip.frame, |pending| pending.at);
            screen.shown();
            let now = Instant::now();
            let (stamped, hw_clock) = flip_shown_timestamp(
                flip.time,
                clock::now(),
                now,
                commit_at,
                monotonic,
                screen.flip.torn,
            );
            let period = screen.period();
            screen.refreshed = if screen.following() {
                screen.grid.forget();
                stamped
            } else {
                screen.grid.place(stamped, period)
            };
            screen.sequence = Some(u64::from(flip.sequence));
            let late = screen
                .flip
                .aimed
                .is_some_and(|aimed| screen.refreshed > aimed + period / 2);
            let game_commits = std::mem::take(&mut screen.queued_game_commits);
            let game = game_commits > 0;
            let cadence = flip_cadence(screen, game, period);
            screen.flip.hitch = hitch(
                screen.refreshed,
                screen.flipped,
                screen.flip.asked,
                screen.flip.aimed,
                period,
                cadence,
            );
            screen.flipped = Some(screen.refreshed);
            if game {
                screen.rhythm.shown(screen.refreshed, game_commits);
            }
            screen.flip.moved = screen.take_cursor_moved();
            if let Some(log) = &mut tty.log
                && let Err(error) = log.write(
                    &screen.output.name(),
                    stamped,
                    Some(flip.sequence),
                    &screen.flip,
                    game,
                    late,
                )
            {
                warn!("the pacing log stops: {error}");
                tty.log = None;
            }
            if let Some(feedback) = screen.feedback.take() {
                send_flip_feedback(feedback, screen, flip.sequence, hw_clock);
            }
            let drawn = screen.flip.ended;
            let hitch = screen.flip.hitch;
            let followed = tty.session.is_active() && screen.commit_ahead(&tty.device);
            shown = Some((drawn, screen.refreshed, late, hitch, followed));
        }
        if let Some((drawn, refreshed, late, hitch, followed)) = shown {
            self.shell.performance.shown(drawn, refreshed, late, hitch);
            if !followed && self.shell.desktop.idle_refresh_step_down && !self.shell.animating() {
                self.arm_tty_idle_refresh(refreshed);
            }
            // Its commit held back, the cursor goes where the pointer is.
            if followed {
                let leads = self.cursor_leads();
                self.backend.pointer_moved(&self.shell, leads);
            }
        }
        if self.frame_queued() {
            self.queue_frame();
        }
    }
}

fn send_flip_feedback(feedback: Presented, screen: &Screen, sequence: u32, hw_clock: bool) {
    let mut flags = Kind::Vsync | Kind::HwCompletion;
    flags.set(Kind::HwClock, hw_clock);
    flags.set(Kind::ZeroCopy, screen.flip.direct);
    flags.set(Kind::Vsync, !screen.flip.torn);
    feedback.presented(
        clock::of(screen.refreshed),
        screen.refresh(),
        u64::from(sequence),
        flags,
    );
}

pub(super) fn flip_shown_timestamp(
    event_time: Duration,
    clock_now: Duration,
    received: Instant,
    committed_at: Instant,
    monotonic: bool,
    torn: bool,
) -> (Instant, bool) {
    if !monotonic {
        return (received, false);
    }
    let stamped = received
        .checked_sub(clock_now.saturating_sub(event_time))
        .unwrap_or(received);
    // Some drivers stamp async page-flip events with the preceding vblank.
    if torn && stamped < committed_at {
        return (received, false);
    }
    (stamped, true)
}

fn flip_cadence(screen: &Screen, game: bool, period: Duration) -> Duration {
    cadence_for(
        &screen.rhythm,
        screen.following(),
        game,
        screen.flip.lead,
        period,
    )
}

pub(super) fn cadence_for(
    rhythm: &Rhythm,
    following: bool,
    game: bool,
    lead: Option<Duration>,
    period: Duration,
) -> Duration {
    let within_period = lead.is_some_and(|lead| lead <= period);
    if !game || !within_period {
        return period;
    }
    if following {
        rhythm.steady_interval(period).unwrap_or(period)
    } else {
        period.saturating_mul(rhythm.steady_multiple(period))
    }
}
