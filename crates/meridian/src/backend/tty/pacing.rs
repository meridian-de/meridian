//! When a display's next frame is drawn and when it is shown, from when
//! it last refreshed.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::performance::Draws;

/// Margin a frame's drawing starts ahead of its refresh beyond the longest
/// recent draw, and the least lead there is. The draw is CPU time; the GPU,
/// the vertical blank and the commit come after it. Measured on an RX 5700
/// XT at 144 Hz, a flip made it nearly always with 3 ms left after the CPU
/// was done, and missed 2-3% of the time with 1-2 ms.
const DRAW_MARGIN: Duration = Duration::from_millis(2);
const MIN_LEAD: Duration = Duration::from_millis(3);
/// How long after a refresh its flip is surely heard: on the tablet's msm
/// within 0.3 ms.
const FLIP_HEARD: Duration = Duration::from_millis(1);
/// The lead of a frame that draws nothing, only putting a client's buffer
/// on the display: listing what it shows, the commit and the display's
/// vertical-blank latch margin.
const DIRECT_LEAD: Duration = Duration::from_micros(2_500);

pub(super) fn shown_at(
    now: Instant,
    refreshed: Instant,
    period: Duration,
    variable: bool,
) -> Instant {
    let next = refreshed + period;
    if now <= next {
        return next;
    }
    if variable || period.is_zero() {
        return now;
    }
    let periods = (now - refreshed).as_nanos().div_ceil(period.as_nanos());
    u64::try_from(periods * period.as_nanos())
        .map_or(now, |since| refreshed + Duration::from_nanos(since))
}

pub(super) fn drawn_for(
    now: Instant,
    refreshed: Instant,
    period: Duration,
    lead: Lead,
    variable: bool,
) -> Instant {
    let mut at = shown_at(now, refreshed, period, variable);
    if variable || period.is_zero() {
        return at;
    }
    while at.saturating_duration_since(now) < lead.least {
        at += period;
    }
    at
}

pub(super) fn callback_time(
    now: Instant,
    refreshed: Instant,
    period: Duration,
    variable: bool,
    told: Option<Instant>,
) -> Instant {
    let at = if variable || period.is_zero() || now <= refreshed {
        now
    } else {
        let periods = (now - refreshed).as_nanos() / period.as_nanos();
        u64::try_from(periods * period.as_nanos())
            .map_or(now, |since| refreshed + Duration::from_nanos(since))
    };
    match told {
        Some(told) if at <= told => now.max(told + Duration::from_millis(1)),
        _ => at,
    }
}

pub(super) fn deadline(
    now: Instant,
    refreshed: Instant,
    drawn: Option<Instant>,
    period: Duration,
    lead: Lead,
    variable: bool,
    queued: bool,
) -> Instant {
    let next = drawn.map_or(now, |drawn| (drawn + period).max(now));
    if variable && !queued {
        return next;
    }
    let mut refresh = shown_at(now, refreshed, period, false);
    if queued {
        refresh += period;
    }
    refresh = refresh.max(next);
    // A GPU waking up can leave a frame needing more than a period.
    while !period.is_zero() && refresh.saturating_duration_since(now) < lead.least {
        refresh += period;
    }
    refresh
        .checked_sub(lead.ahead)
        .map_or(now, |deadline| deadline.max(now))
}

pub(super) fn left_for_later(dues: &[Instant], now: Instant, drawing: Duration) -> Vec<bool> {
    let by = now + drawing;
    if dues.iter().all(|&due| due > by) {
        return vec![false; dues.len()];
    }
    dues.iter().map(|&due| due > by).collect()
}

pub(super) fn sequence_at(last: u64, refreshed: Instant, at: Instant, period: Duration) -> u64 {
    let since = at.saturating_duration_since(refreshed).as_nanos();
    let period = period.as_nanos().max(1);
    let periods = (since + period / 2) / period;
    last + u64::try_from(periods).unwrap_or(u64::MAX).max(1)
}

pub(super) fn hitch(
    shown: Instant,
    flipped: Option<Instant>,
    asked: Option<Instant>,
    aimed: Option<Instant>,
    period: Duration,
    cadence: Duration,
) -> Option<(Duration, u32)> {
    let step = cadence.max(period);
    let next = flipped.and_then(|flipped| flipped.checked_add(step));
    let expected = match (asked, next) {
        (Some(asked), Some(next)) if asked < next => aimed.map_or(next, |aimed| next.min(aimed)),
        _ => aimed?,
    };
    let late = shown.saturating_duration_since(expected);
    if period.is_zero() || late < period / 2 {
        return None;
    }
    let skipped = (late + period / 2).as_nanos() / period.as_nanos();
    Some((late, u32::try_from(skipped).unwrap_or(u32::MAX)))
}

/// The refresh a display's last frame was drawn or held for, whether or
/// not it changed anything, so that a frame asked for again with nothing
/// new is not drawn for it twice. One that changed nothing gives way, once,
/// to an update applied after it, as a frame asked for by input that only
/// a client takes changes nothing: a client whose update comes just after
/// the frame started would otherwise miss every other refresh.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct DrawnFor {
    refresh: Option<Instant>,
    changed: bool,
    given_way: Option<Instant>,
}

impl DrawnFor {
    pub fn drawn(&mut self, refresh: Instant, changed: bool) {
        self.refresh = Some(refresh);
        self.changed = changed;
    }

    /// An update was applied, held back first or not.
    pub fn let_through(&mut self) {
        if !self.changed && self.refresh.is_some() && self.given_way != self.refresh {
            self.given_way = self.refresh.take();
        }
    }

    pub fn refresh(&self) -> Option<Instant> {
        self.refresh
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lead {
    pub ahead: Duration,
    pub least: Duration,
}

pub(super) fn lead(draw: Option<Duration>, wait: Duration, period: Duration) -> Lead {
    let most = most_lead(period);
    match draw {
        Some(draw) => waiting(alone(draw).min(most), wait, period),
        None => Lead {
            ahead: most,
            least: most / 2,
        },
    }
}

/// The lead of the first frame after the GPU rested, which took `draw` when
/// frames were last drawn: its draw is given its whole margin, past the
/// most, as the clock it starts at is low. At 120 Hz the app grid's first
/// frame after a rest of under a second, its GPU waking for 4-5.6 ms, took
/// 12.5-15 ms against a lead capped at the most of 11.3-12.7. Frames in a
/// row stay within the most: one at a time, a lead past a period would
/// leave every other refresh without a frame.
pub(super) fn rested_lead(draw: Duration, wait: Duration, period: Duration) -> Lead {
    waiting(alone(draw), wait, period)
}

pub(super) fn after_a_rest(wake: &Wake, now: Instant, period: Duration) -> bool {
    wake.rested(now, period * 2)
}

fn alone(draw: Duration) -> Duration {
    (draw * 3 / 2 + DRAW_MARGIN).max(MIN_LEAD)
}

fn waiting(alone: Duration, wait: Duration, period: Duration) -> Lead {
    let ahead = (alone + wait).min(period + most_lead(period));
    // Keep `least` below `ahead` so normal timer wakeup jitter after
    // `deadline` still targets the same refresh instead of bumping by +1 period.
    let least_cap = ahead.saturating_sub(FLIP_HEARD).max(ahead / 2);
    Lead {
        ahead,
        least: (alone / 2 + wait).min(least_cap),
    }
}

impl Lead {
    /// The lead of a frame drawn once the one queued is shown, which it
    /// cannot start before: the most at most.
    pub fn behind_one(self, period: Duration) -> Self {
        let ahead = self.ahead.min(most_lead(period));
        Self {
            ahead,
            least: self.least.min(ahead),
        }
    }
}

fn most_lead(period: Duration) -> Duration {
    period.saturating_sub(FLIP_HEARD).max(period * 3 / 4)
}

pub(super) fn ahead_lead(
    draws: Draws,
    wake: &Wake,
    wait: Duration,
    period: Duration,
) -> Option<Lead> {
    let draw = draws.longest?;
    let mostly = draws.mostly.max(draws.run)?;
    let most = most_lead(period);
    let one_at_a_time = wake.expected_after(period.saturating_sub(mostly));
    (mostly + one_at_a_time + DRAW_MARGIN > most).then(|| {
        let alone = draw * 3 / 2 + DRAW_MARGIN;
        let ahead = (alone + wait).min(period + most);
        let least_cap = ahead.saturating_sub(FLIP_HEARD).max(ahead / 2);
        Lead {
            ahead,
            least: (alone / 2 + wait).min(least_cap),
        }
    })
}

pub(super) fn direct_lead(period: Duration) -> Lead {
    let ahead = DIRECT_LEAD.min(period.saturating_sub(FLIP_HEARD));
    Lead {
        ahead,
        least: ahead / 2,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LastFlip {
    Drawn,
    DirectScanout,
    CursorOnly { shown: bool },
}

pub(super) fn uses_direct_lead(last: LastFlip, cursor_only_expected: bool) -> bool {
    match last {
        LastFlip::DirectScanout => true,
        LastFlip::CursorOnly { shown } => shown && cursor_only_expected,
        LastFlip::Drawn => false,
    }
}

/// How many refreshes back the flips a display's grid is fitted to reach.
const GRID_SPAN: u32 = 64;

/// A display's refreshes, placed by the flips it told of lately. The time a
/// flip event carries can be off its refresh: on the tablet's msm they lie
/// in a band 0.75 ms wide, enough for a client timing its frames 0.5 ms
/// ahead of a refresh by one flip to be a refresh late by the next. Each
/// refresh is placed where the flips of the last [`GRID_SPAN`] refreshes
/// put it on average, whole periods apart; after a longer rest, where its
/// own flip does. The periods between flips are counted from their times:
/// msm's vblank count stands still while its interrupt is off, 6 across a
/// rest of 34 refreshes.
#[derive(Debug, Default)]
pub(super) struct Grid {
    heard: VecDeque<Instant>,
    period: Duration,
}

impl Grid {
    /// Where the refresh whose flip was told at `at` lies on the grid of a
    /// display refreshing every `period`.
    pub fn place(&mut self, at: Instant, period: Duration) -> Instant {
        if period != self.period {
            self.heard.clear();
            self.period = period;
        }
        if period.is_zero() {
            return at;
        }
        let reach = period * GRID_SPAN;
        self.heard
            .retain(|&time| time <= at && at.duration_since(time) < reach);
        self.heard.push_back(at);
        let period = nanos(period);
        let sum: i128 = self
            .heard
            .iter()
            .map(|&time| {
                let before = -apart(time, at);
                let periods = (before + period / 2) / period;
                periods * period - before
            })
            .sum();
        let count = i128::try_from(self.heard.len()).unwrap_or(1);
        shifted(at, sum / count)
    }

    /// Flips that come as soon as a frame is ready say nothing of a grid.
    pub fn forget(&mut self) {
        self.heard.clear();
    }
}

fn nanos(span: Duration) -> i128 {
    i128::try_from(span.as_nanos()).unwrap_or(i128::MAX)
}

fn apart(at: Instant, from: Instant) -> i128 {
    match at.checked_duration_since(from) {
        Some(later) => nanos(later),
        None => -nanos(from - at),
    }
}

fn shifted(at: Instant, by: i128) -> Instant {
    let span = Duration::from_nanos(u64::try_from(by.unsigned_abs()).unwrap_or(u64::MAX));
    if by >= 0 {
        at.checked_add(span).unwrap_or(at)
    } else {
        at.checked_sub(span).unwrap_or(at)
    }
}

pub(super) fn vrr_fence_deadline(
    refreshed: Instant,
    period: Duration,
    longest: Duration,
    expected: Option<Duration>,
) -> Option<Instant> {
    let lead = direct_lead(period);
    let interval = expected.unwrap_or(longest).min(longest);
    let margin = if interval < longest {
        lead.least
    } else {
        lead.ahead
    };
    let target = refreshed.checked_add(interval)?;
    Some(target.checked_sub(margin).unwrap_or(refreshed))
}

pub(super) fn fence_deadline(
    now: Instant,
    refreshed: Instant,
    period: Duration,
    blank: (u16, u16),
) -> Instant {
    let last = callback_time(now, refreshed, period, false, None);
    let (start, lines) = blank;
    if lines == 0 {
        return last;
    }
    last + period * u32::from(start) / u32::from(lines)
}

/// Rests told apart: under 1 ms, 1-2, 2-4 and on, doubling, the last for
/// 256 ms and over.
const RESTS: usize = 10;
/// The waits kept for each, the longest of them expected.
const KEPT: usize = 4;
/// How much longer than after the shortest rest a wait after a longer one
/// has to be for frames drawn while something moves to be spared it, the
/// GPU kept from that rest instead.
const WORTH_KEEPING_AWAKE: Duration = Duration::from_millis(1);

/// The most unpaired display frames or GPU runs kept waiting for their
/// counterpart's ticket.
const UNPAIRED: usize = 8;

/// How long the GPU waits before it runs a frame handed to it, by how long
/// it rested before: one that powered down wakes first (up to ~6 ms after a
/// 50 ms idle on mobile GPUs), and drawing has to start early enough for
/// that too. Learned from the frames shown, each rest on its own, so that
/// the rare frames after a rest are not forgotten among the many in a row.
#[derive(Debug, Default)]
pub(super) struct Wake {
    rested_since: Option<Instant>,
    busy: bool,
    unpaired_shown: VecDeque<(u64, Duration, Duration)>,
    unpaired_gpu: VecDeque<(u64, Duration)>,
    waits: [[Option<Duration>; KEPT]; RESTS],
    next: [usize; RESTS],
}

impl Wake {
    /// A frame was handed to the GPU.
    pub fn handed(&mut self) {
        self.busy = true;
    }

    fn record(&mut self, rest: Duration, handed: Duration, took: Duration) {
        let at = rested(rest);
        self.waits[at][self.next[at]] = Some(handed.saturating_sub(took));
        self.next[at] = (self.next[at] + 1) % KEPT;
    }

    /// A frame handed to the GPU at `submitted` with timeline `ticket` was
    /// done at `fenced`. One that waited there for clients' buffers tells
    /// nothing of how long the GPU itself waits.
    pub fn shown(&mut self, ticket: u64, submitted: Instant, fenced: Instant, for_clients: bool) {
        if let Some(since) = self.rested_since.filter(|_| !for_clients) {
            let rest = submitted.saturating_duration_since(since);
            let handed = fenced.saturating_duration_since(submitted.max(since));
            let matched = self
                .unpaired_gpu
                .iter()
                .position(|&(t, _)| t == ticket)
                .and_then(|pos| self.unpaired_gpu.remove(pos));
            if let Some((_, took)) = matched {
                self.record(rest, handed, took);
            } else {
                if self.unpaired_shown.len() >= UNPAIRED {
                    self.unpaired_shown.pop_front();
                }
                self.unpaired_shown.push_back((ticket, rest, handed));
            }
        }
        self.rested_since = Some(self.rested_since.map_or(fenced, |since| since.max(fenced)));
        self.busy = false;
    }

    /// What the GPU itself took over the run with timeline `ticket`: the
    /// rest of its time to the fence it waited. Runs that are not a display
    /// frame are ignored once displaced.
    pub fn gpu_took(&mut self, ticket: u64, took: Duration) {
        let matched = self
            .unpaired_shown
            .iter()
            .position(|&(t, _, _)| t == ticket)
            .and_then(|pos| self.unpaired_shown.remove(pos));
        if let Some((_, rest, handed)) = matched {
            self.record(rest, handed, took);
        } else {
            if self.unpaired_gpu.len() >= UNPAIRED {
                self.unpaired_gpu.pop_front();
            }
            self.unpaired_gpu.push_back((ticket, took));
        }
    }

    /// Whether the GPU, handed nothing until `next`, would have rested long
    /// enough by then to wait as it did after rests as long, which a frame
    /// is better spared: it is kept from that rest.
    pub fn rests_too_long_by(&self, next: Instant) -> bool {
        if self.busy || self.rested_since.is_none() {
            return false;
        }
        let shortest = (0..RESTS)
            .find_map(|at| self.waits[at].iter().flatten().max().copied())
            .unwrap_or_default();
        self.expected(next) >= shortest + WORTH_KEEPING_AWAKE
    }

    /// The GPU was handed a run with nothing in it at `at`, which it is
    /// done with at once: it rests from then on.
    pub fn kept_awake(&mut self, at: Instant) {
        self.rested_since = Some(self.rested_since.map_or(at, |since| since.max(at)));
    }

    /// Whether the GPU has had nothing to do for a whole `period` by `now`,
    /// its clock coming down meanwhile.
    pub fn rested(&self, now: Instant, period: Duration) -> bool {
        !self.busy
            && self
                .rested_since
                .is_some_and(|since| now.saturating_duration_since(since) >= period)
    }

    /// How long a frame handed over now is expected to wait: the longest
    /// lately after a rest as long, or the nearest shorter one known; with
    /// a frame still on the GPU, as after the shortest rest known.
    pub fn expected(&self, now: Instant) -> Duration {
        let Some(since) = self.rested_since else {
            return Duration::ZERO;
        };
        if self.busy {
            return (0..RESTS)
                .find_map(|at| self.longest(at))
                .unwrap_or_default();
        }
        self.expected_after(now.saturating_duration_since(since))
    }

    fn expected_after(&self, rest: Duration) -> Duration {
        (0..=rested(rest))
            .rev()
            .find_map(|at| self.longest(at))
            .unwrap_or_default()
    }

    fn longest(&self, at: usize) -> Option<Duration> {
        self.waits[at].iter().flatten().max().copied()
    }
}

fn rested(rest: Duration) -> usize {
    let ms = rest.as_millis();
    let at = u128::BITS - ms.leading_zeros();
    usize::try_from(at).map_or(RESTS - 1, |at| at.min(RESTS - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    /// 144 Hz.
    const PERIOD: Duration = Duration::from_nanos(6_944_444);

    #[test]
    fn a_frame_committed_before_the_blank_is_wanted_by_its_start_and_in_it_at_once() {
        let refreshed = Instant::now();
        let blank = (1080, 1125);
        let start = |refresh: u32| refreshed + PERIOD * refresh + PERIOD * 1080 / 1125;
        assert_eq!(
            fence_deadline(refreshed + PERIOD / 2, refreshed, PERIOD, blank),
            start(0)
        );
        let in_blank = refreshed + PERIOD * 99 / 100;
        assert_eq!(fence_deadline(in_blank, refreshed, PERIOD, blank), start(0));
        assert!(start(0) < in_blank);
        let later = refreshed + PERIOD * 3 + PERIOD / 4;
        assert_eq!(fence_deadline(later, refreshed, PERIOD, blank), start(3));
    }

    #[test]
    fn a_frame_drawn_right_after_a_refresh_is_shown_at_the_next() {
        let refreshed = Instant::now();
        assert_eq!(
            shown_at(refreshed + MS, refreshed, PERIOD, false),
            refreshed + PERIOD
        );
    }

    #[test]
    fn after_a_rest_a_frame_is_shown_at_the_next_refresh_on_the_grid() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD * 10 + 3 * MS;
        assert_eq!(
            shown_at(now, refreshed, PERIOD, false),
            refreshed + PERIOD * 11
        );
        assert_eq!(
            shown_at(refreshed + PERIOD * 10, refreshed, PERIOD, false),
            refreshed + PERIOD * 10
        );
    }

    #[test]
    fn callbacks_carry_the_last_refresh_on_the_grid_however_long_ago_one_was_heard() {
        let refreshed = Instant::now();
        let at = |now| callback_time(now, refreshed, PERIOD, false, None);
        assert_eq!(at(refreshed + MS), refreshed);
        assert_eq!(
            at(refreshed + PERIOD * 10 + 3 * MS),
            refreshed + PERIOD * 10
        );
    }

    #[test]
    fn under_vrr_callbacks_carry_the_time_they_are_told_at() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD * 10 + 3 * MS;
        assert_eq!(callback_time(now, refreshed, PERIOD, true, None), now);
    }

    #[test]
    fn callbacks_told_twice_in_a_refresh_carry_a_later_time_the_second_time() {
        let refreshed = Instant::now();
        let first = callback_time(refreshed + MS, refreshed, PERIOD, false, None);
        let now = refreshed + 2 * MS;
        let second = callback_time(now, refreshed, PERIOD, false, Some(first));
        assert_eq!(second, now);
        let third = callback_time(now, refreshed, PERIOD, true, Some(second));
        assert_eq!(third, now + MS);
    }

    #[test]
    fn a_display_whose_deadline_is_to_come_is_left_to_it_by_another_due_now() {
        let now = Instant::now();
        // A 120 Hz display due now, a 60 Hz one due 6 ms on.
        let dues = [now, now + 6 * MS];
        assert_eq!(left_for_later(&dues, now, MS), [false, true]);
        // Due before the frame's drawing is over, it is drawn with it.
        assert_eq!(left_for_later(&dues, now, 7 * MS), [false, false]);
        // A frame asked for before any deadline draws on every display.
        let none_due = [now + 2 * MS, now + 6 * MS];
        assert_eq!(left_for_later(&none_due, now, MS), [false, false]);
    }

    #[test]
    fn drawing_starts_the_lead_ahead_of_the_next_refresh() {
        let refreshed = Instant::now();
        let due = deadline(
            refreshed + MS,
            refreshed,
            None,
            PERIOD,
            Lead {
                ahead: 2 * MS,
                least: 2 * MS / 2,
            },
            false,
            false,
        );
        assert_eq!(due + 2 * MS, refreshed + PERIOD);
    }

    #[test]
    fn after_a_rest_the_deadline_is_on_the_grid() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD * 10 + MS;
        let due = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            Lead {
                ahead: 2 * MS,
                least: 2 * MS / 2,
            },
            false,
            false,
        );
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 11);
    }

    #[test]
    fn a_deadline_already_passed_draws_now() {
        let refreshed = Instant::now();
        let now = refreshed + 5 * MS;
        assert_eq!(
            deadline(
                now,
                refreshed,
                None,
                PERIOD,
                Lead {
                    ahead: 3 * MS,
                    least: 3 * MS / 2
                },
                false,
                false
            ),
            now
        );
    }

    #[test]
    fn with_under_half_the_lead_left_the_deadline_is_for_the_refresh_after() {
        let refreshed = Instant::now();
        let now = refreshed + 6 * MS;
        let due = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            Lead {
                ahead: 3 * MS,
                least: 3 * MS / 2,
            },
            false,
            false,
        );
        assert_eq!(due + 3 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn with_a_frame_waiting_the_deadline_is_for_the_refresh_after() {
        let refreshed = Instant::now();
        let now = refreshed + MS;
        let due = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            Lead {
                ahead: 2 * MS,
                least: 2 * MS / 2,
            },
            false,
            true,
        );
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn under_vrr_there_is_no_lead() {
        let refreshed = Instant::now();
        let now = refreshed + MS;
        assert_eq!(
            deadline(
                now,
                refreshed,
                None,
                PERIOD,
                Lead {
                    ahead: 2 * MS,
                    least: 2 * MS / 2
                },
                true,
                false
            ),
            now
        );
        // The loop sleeps until the frame waiting is shown.
        assert!(
            deadline(
                now,
                refreshed,
                None,
                PERIOD,
                Lead {
                    ahead: 2 * MS,
                    least: MS
                },
                true,
                true
            ) > now
        );
    }

    #[test]
    fn a_refresh_drawn_for_already_is_not_drawn_for_again() {
        let refreshed = Instant::now();
        let drawn = Some(refreshed + PERIOD);
        // Drawn at the deadline, changing nothing, with the lead not over.
        let now = refreshed + 5 * MS;
        let due = deadline(
            now,
            refreshed,
            drawn,
            PERIOD,
            Lead {
                ahead: 2 * MS,
                least: 2 * MS / 2,
            },
            false,
            false,
        );
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn under_vrr_a_frame_that_changed_nothing_waits_a_period() {
        let refreshed = Instant::now();
        let drawn = refreshed + PERIOD * 3;
        let now = drawn + MS;
        let due = deadline(
            now,
            refreshed,
            Some(drawn),
            PERIOD,
            Lead {
                ahead: 2 * MS,
                least: 2 * MS / 2,
            },
            true,
            false,
        );
        assert_eq!(due, drawn + PERIOD);
        let later = drawn + PERIOD * 2;
        let due = deadline(
            later,
            refreshed,
            Some(drawn),
            PERIOD,
            Lead {
                ahead: 2 * MS,
                least: 2 * MS / 2,
            },
            true,
            false,
        );
        assert_eq!(due, later);
    }

    #[test]
    fn a_frame_needing_more_than_is_left_is_drawn_for_the_refresh_after() {
        let refreshed = Instant::now();
        // Half the lead is left, but the frame needs more.
        let now = refreshed + PERIOD.saturating_sub(4 * MS);
        let due = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            Lead {
                ahead: 6 * MS,
                least: 5 * MS,
            },
            false,
            false,
        );
        assert_eq!(due + 6 * MS, refreshed + PERIOD * 2);
        let due = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            Lead {
                ahead: 6 * MS,
                least: 3 * MS,
            },
            false,
            false,
        );
        assert_eq!(due, now, "what it needs is left");
    }

    #[test]
    fn a_frame_drawing_nothing_is_still_shown_at_a_refresh_just_ahead() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD.saturating_sub(DIRECT_LEAD + MS / 2);
        let next = refreshed + PERIOD;
        let direct = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            direct_lead(PERIOD),
            false,
            false,
        );
        assert_eq!(
            direct + DIRECT_LEAD,
            next,
            "for the refresh {:?} away",
            next - now
        );
        // Normal wakeup jitter just past `direct` still targets `next`.
        assert_eq!(
            drawn_for(
                direct + Duration::from_micros(200),
                refreshed,
                PERIOD,
                direct_lead(PERIOD),
                false
            ),
            next
        );
        // Drawn, with the GPU to wake, it is for the refresh after.
        let drawn = deadline(
            now,
            refreshed,
            None,
            PERIOD,
            lead(Some(MS), 5 * MS, PERIOD),
            false,
            false,
        );
        assert_eq!(drawn + lead(Some(MS), 5 * MS, PERIOD).ahead, next + PERIOD);
    }

    #[test]
    fn a_gpu_waking_up_takes_its_wait_from_the_lead_whole() {
        let sixty = Duration::from_micros(16_667);
        let warm = lead(Some(2 * MS), Duration::ZERO, sixty);
        assert_eq!((warm.ahead, warm.least), (5 * MS, 5 * MS / 2));
        let waking = lead(Some(2 * MS), 4 * MS, sixty);
        assert_eq!(waking.ahead, 9 * MS);
        assert_eq!(waking.least, 5 * MS / 2 + 4 * MS);
        let after_a_rest = lead(None, 4 * MS, sixty);
        assert_eq!(after_a_rest.ahead, sixty.saturating_sub(FLIP_HEARD));
    }

    #[test]
    fn a_frame_waiting_for_the_gpu_longer_than_a_period_leaves_is_drawn_for_the_refresh_after() {
        let period = Duration::from_micros(8_333);
        let most = period.saturating_sub(FLIP_HEARD);
        let waking = lead(Some(4 * MS), 6 * MS, period);
        assert_eq!(waking.ahead, most + 6 * MS);
        assert!(waking.least > period, "{waking:?}");
        let refreshed = Instant::now();
        let due = deadline(
            refreshed + MS,
            refreshed,
            None,
            period,
            waking,
            false,
            false,
        );
        assert_eq!(due + waking.ahead, refreshed + period * 2);
        // Never further than a period more than the most.
        assert_eq!(lead(Some(4 * MS), 20 * MS, period).ahead, period + most);
        // After a rest the draw is given its whole margin with the wait;
        // in a row it is kept within the most.
        assert_eq!(rested_lead(6 * MS, 4 * MS, period).ahead, 15 * MS);
        assert_eq!(rested_lead(6 * MS, 5 * MS, period).ahead, period + most);
        assert_eq!(rested_lead(2 * MS, 2 * MS, period).ahead, 7 * MS);
        assert_eq!(lead(Some(6 * MS), 4 * MS, period).ahead, most + 4 * MS);
        // Started at its deadline, it is drawn for the refresh it was due for.
        assert_eq!(
            drawn_for(due, refreshed, period, waking, false),
            refreshed + period * 2
        );
        // Even a clamped rested lead keeps enough room below `ahead` that
        // slight wakeup jitter does not push it three refreshes out.
        let clamped = rested_lead(20 * MS, MS, period);
        let due_clamped = deadline(
            refreshed + MS,
            refreshed,
            None,
            period,
            clamped,
            false,
            false,
        );
        assert_eq!(
            drawn_for(
                due_clamped + Duration::from_micros(200),
                refreshed,
                period,
                clamped,
                false
            ),
            refreshed + period * 2
        );
        // Behind a frame queued, it starts once that one is shown.
        let behind = waking.behind_one(period);
        assert_eq!((behind.ahead, behind.least), (most, most));
        let due = deadline(refreshed + MS, refreshed, None, period, behind, false, true);
        assert!(due > refreshed + MS, "no deadline passed already: {due:?}");
    }

    fn draws(longest: u32, mostly: u32) -> Draws {
        Draws {
            longest: Some(longest * MS),
            mostly: Some(mostly * MS),
            run: None,
            before: None,
            drawing: None,
        }
    }

    fn waking(rest: Duration, wait: Duration) -> (Wake, Instant) {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        for _ in 0..4 {
            shown_after(&mut wake, &mut at, rest, wait + MS);
            shown_after(&mut wake, &mut at, Duration::ZERO, MS);
        }
        (wake, at)
    }

    #[test]
    fn frames_fitting_in_the_most_lead_are_not_drawn_ahead() {
        let ninety = Duration::from_micros(11_111);
        let unknown = Wake::default();
        assert_eq!(
            ahead_lead(Draws::default(), &unknown, Duration::ZERO, ninety),
            None
        );
        assert_eq!(
            ahead_lead(draws(8, 8), &unknown, Duration::ZERO, ninety),
            None
        );
        // The wait for the GPU to wake that frames one at a time get, after
        // the 3 ms the period leaves them, counts too.
        let (waking, _) = waking(3 * MS, MS);
        assert!(ahead_lead(draws(8, 8), &waking, Duration::ZERO, ninety).is_some());
        // One long frame now and then is not enough.
        assert_eq!(
            ahead_lead(draws(20, 6), &unknown, Duration::ZERO, ninety),
            None
        );
    }

    #[test]
    fn frames_go_ahead_or_not_alike_with_a_frame_on_the_gpu_or_none() {
        let ninety = Duration::from_micros(11_111);
        let (mut wake, at) = waking(3 * MS, MS);
        let now = at + 3 * MS;
        let rested = wake.expected(now);
        let ahead_rested = ahead_lead(draws(8, 8), &wake, rested, ninety);
        let fits_rested = ahead_lead(draws(7, 7), &wake, rested, ninety);
        wake.handed();
        let busy = wake.expected(now);
        assert!(busy < rested);
        assert!(ahead_rested.is_some());
        assert!(ahead_lead(draws(8, 8), &wake, busy, ninety).is_some());
        assert_eq!(fits_rested, None);
        assert_eq!(ahead_lead(draws(7, 7), &wake, busy, ninety), None);
    }

    #[test]
    fn frames_longer_than_one_lead_gives_are_drawn_ahead_by_the_longest() {
        let ninety = Duration::from_micros(11_111);
        let unknown = Wake::default();
        let ahead = ahead_lead(draws(12, 9), &unknown, Duration::ZERO, ninety).unwrap();
        assert_eq!(ahead.ahead, 20 * MS);
        assert_eq!(ahead.least, 10 * MS);
        // At most a period more than one frame at a time has.
        let longest = ahead_lead(draws(20, 9), &unknown, Duration::ZERO, ninety).unwrap();
        assert_eq!(longest.ahead, ninety + ninety.saturating_sub(FLIP_HEARD));
    }

    #[test]
    fn the_lead_is_a_draw_and_a_half_and_a_margin_within_bounds() {
        let sixty = Duration::from_micros(16_667);
        assert_eq!(
            lead(Some(Duration::ZERO), Duration::ZERO, sixty).ahead,
            MIN_LEAD
        );
        assert_eq!(lead(Some(2 * MS), Duration::ZERO, sixty).ahead, 5 * MS);
        assert_eq!(
            lead(Some(10 * MS), Duration::ZERO, sixty).ahead,
            sixty.saturating_sub(FLIP_HEARD)
        );
        // At 144 Hz a frame drawn under load, the GPU's part with it, still
        // fits.
        assert_eq!(lead(Some(2 * MS), Duration::ZERO, PERIOD).ahead, 5 * MS);
        assert_eq!(
            lead(Some(4 * MS), Duration::ZERO, PERIOD).ahead,
            PERIOD.saturating_sub(FLIP_HEARD)
        );
        // Above 250 Hz three quarters of a period is less than the least
        // lead, and more than all but the time a flip is heard in.
        let fast = Duration::from_micros(2_778);
        assert_eq!(
            lead(Some(Duration::ZERO), Duration::ZERO, fast).ahead,
            fast * 3 / 4
        );
        // After a rest the most.
        assert_eq!(
            lead(None, Duration::ZERO, sixty).ahead,
            sixty.saturating_sub(FLIP_HEARD)
        );
    }

    #[test]
    fn a_refresh_on_the_grid_counts_on_from_the_last_sequence() {
        let refreshed = Instant::now();
        assert_eq!(sequence_at(700, refreshed, refreshed + PERIOD, PERIOD), 701);
        let at = shown_at(refreshed + PERIOD * 9 + MS, refreshed, PERIOD, false);
        assert_eq!(sequence_at(700, refreshed, at, PERIOD), 710);
        // Under VRR the refresh comes whenever the frame is ready.
        let late = refreshed + PERIOD * 3 / 2;
        assert_eq!(sequence_at(700, refreshed, late, PERIOD), 702);
        assert_eq!(sequence_at(700, refreshed, refreshed + MS, PERIOD), 701);
    }

    #[test]
    fn under_vrr_a_frame_is_shown_as_soon_as_the_display_may_refresh() {
        let refreshed = Instant::now();
        let now = refreshed + 15 * MS;
        assert_eq!(shown_at(now, refreshed, PERIOD, true), now);
        assert_eq!(
            shown_at(refreshed + 2 * MS, refreshed, PERIOD, true),
            refreshed + PERIOD
        );
    }

    #[test]
    fn motion_kept_up_is_expected_at_the_refresh_after_the_last_flip() {
        let flipped = Instant::now();
        let asked = Some(flipped + PERIOD * 9 / 10);
        // Drawn for the refresh after, with too little left for the next.
        let aimed = Some(flipped + PERIOD * 2);
        assert_eq!(
            hitch(
                flipped + PERIOD * 2,
                Some(flipped),
                asked,
                aimed,
                PERIOD,
                PERIOD
            ),
            Some((PERIOD, 1))
        );
        assert_eq!(
            hitch(
                flipped + PERIOD * 3,
                Some(flipped),
                asked,
                aimed,
                PERIOD,
                PERIOD
            ),
            Some((PERIOD * 2, 2))
        );
        assert_eq!(
            hitch(
                flipped + PERIOD,
                Some(flipped),
                asked,
                Some(flipped + PERIOD),
                PERIOD,
                PERIOD
            ),
            None
        );
    }

    #[test]
    fn steady_multi_vblank_cadence_ignores_idle_refreshes_and_counts_drops() {
        let flipped = Instant::now();
        let cadence = PERIOD * 2;
        let asked_before_first = Some(flipped + PERIOD * 9 / 10);
        let target = flipped + cadence;
        assert_eq!(
            hitch(
                target,
                Some(flipped),
                asked_before_first,
                Some(target),
                PERIOD,
                cadence
            ),
            None
        );
        // A late commit missing the second refresh still counts as skipped.
        let late_ask = (flipped + cadence).checked_sub(MS);
        assert_eq!(
            hitch(
                flipped + PERIOD * 3,
                Some(flipped),
                late_ask,
                Some(flipped + PERIOD * 3),
                PERIOD,
                cadence
            ),
            Some((PERIOD, 1))
        );
        // A frame aimed earlier than the steady cadence still reports lateness.
        assert_eq!(
            hitch(
                target,
                Some(flipped),
                asked_before_first,
                Some(flipped + PERIOD),
                PERIOD,
                cadence
            ),
            Some((PERIOD, 1))
        );
    }

    #[test]
    fn a_frame_asked_for_after_a_rest_is_expected_at_the_refresh_it_was_drawn_for() {
        let flipped = Instant::now();
        let asked = Some(flipped + PERIOD * 99 / 10);
        let aimed = flipped + PERIOD * 11;
        assert_eq!(
            hitch(aimed, Some(flipped), asked, Some(aimed), PERIOD, PERIOD),
            None
        );
        assert_eq!(
            hitch(
                aimed + PERIOD,
                Some(flipped),
                asked,
                Some(aimed),
                PERIOD,
                PERIOD
            ),
            Some((PERIOD, 1))
        );
        // Under VRR a frame after a rest has no refresh to be late for.
        assert_eq!(
            hitch(aimed + PERIOD, Some(flipped), asked, None, PERIOD, PERIOD),
            None
        );
    }

    #[test]
    fn a_flip_off_the_grid_by_less_than_half_a_period_is_no_hitch() {
        let flipped = Instant::now();
        let asked = Some(flipped + MS);
        let shown = flipped + PERIOD + PERIOD / 3;
        assert_eq!(
            hitch(shown, Some(flipped), asked, None, PERIOD, PERIOD),
            None
        );
    }

    #[test]
    fn a_frame_that_changed_nothing_gives_way_once_to_an_update_let_through() {
        let refreshed = Instant::now();
        let lead = Lead {
            ahead: 4 * MS,
            least: 2 * MS,
        };
        let refresh = refreshed + PERIOD;
        let mut drawn = DrawnFor::default();
        drawn.drawn(refresh, false);
        // The update's buffer was ready just after the frame started, with
        // more than the least left.
        let ready = refreshed + 4 * MS;
        let due = |drawn: &DrawnFor| {
            deadline(
                ready,
                refreshed,
                drawn.refresh(),
                PERIOD,
                lead,
                false,
                false,
            )
        };
        assert_eq!(due(&drawn) + lead.ahead, refresh + PERIOD);
        drawn.let_through();
        assert_eq!(due(&drawn), ready, "drawn for the refresh it nearly missed");
        drawn.drawn(refresh, false);
        drawn.let_through();
        assert_eq!(drawn.refresh(), Some(refresh), "given way only once");
        drawn.drawn(refresh + PERIOD, false);
        drawn.let_through();
        assert_eq!(drawn.refresh(), None, "once for each refresh");
    }

    #[test]
    fn a_frame_that_changed_something_keeps_its_refresh() {
        let refresh = Instant::now();
        let mut drawn = DrawnFor::default();
        drawn.drawn(refresh, true);
        drawn.let_through();
        assert_eq!(drawn.refresh(), Some(refresh));
    }

    /// A frame handed over `rest` after the last, done `handed` later, of
    /// which the GPU itself took 1 ms.
    fn shown_after(wake: &mut Wake, at: &mut Instant, rest: Duration, handed: Duration) {
        static TICKET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let ticket = TICKET.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *at += rest;
        wake.shown(ticket, *at, *at + handed, false);
        wake.gpu_took(ticket, MS);
        *at += handed;
    }

    #[test]
    fn after_a_rest_the_gpu_is_expected_to_wait_as_it_did_after_one_before() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        for _ in 0..20 {
            shown_after(&mut wake, &mut at, MS, 2 * MS);
        }
        shown_after(&mut wake, &mut at, 300 * MS, 7 * MS);
        for _ in 0..100 {
            shown_after(&mut wake, &mut at, MS, 2 * MS);
        }
        assert_eq!(
            wake.expected(at + MS),
            MS,
            "busy, it waits what it did busy"
        );
        assert_eq!(
            wake.expected(at + 300 * MS),
            6 * MS,
            "the wait after the last rest as long, not forgotten among frames in a row"
        );
        assert_eq!(
            wake.expected(at + 2000 * MS),
            6 * MS,
            "longer rests are counted with the longest"
        );
    }

    #[test]
    fn with_a_frame_still_on_the_gpu_it_is_not_resting() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, 300 * MS, 7 * MS);
        wake.handed();
        assert_eq!(wake.expected(at + 300 * MS), MS);
    }

    #[test]
    fn a_frame_handed_over_behind_one_waking_up_does_not_learn_its_wait() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        // Handed over 300 ms after the last, this one waits 6 ms, and the
        // next is handed over 2 ms into it.
        let woken = at + 300 * MS;
        wake.shown(100, woken, woken + 7 * MS, false);
        wake.gpu_took(100, MS);
        wake.shown(101, woken + 2 * MS, woken + 9 * MS, false);
        wake.gpu_took(101, MS);
        wake.handed();
        assert_eq!(wake.expected(woken + 9 * MS), MS);
    }

    #[test]
    fn a_frame_that_waited_for_clients_buffers_does_not_learn_its_wait() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        at += MS;
        wake.shown(200, at, at + 9 * MS, true);
        wake.gpu_took(200, MS);
        at += 9 * MS;
        assert_eq!(wake.expected(at + MS), MS);
    }

    #[test]
    fn unrelated_gpu_runs_and_early_timestamps_do_not_poison_wait() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        // An unrelated short offscreen pass arrives right after a heavy
        // frame flips, while the real frame's GPU time arrived earlier.
        at += MS;
        wake.gpu_took(501, 6 * MS);
        wake.shown(501, at, at + 7 * MS, false);
        wake.gpu_took(500, Duration::from_micros(200));
        at += 7 * MS;
        assert_eq!(wake.expected(at + MS), MS);
    }

    #[test]
    fn a_gpu_resting_into_a_wait_is_kept_from_it() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        assert!(!wake.rests_too_long_by(at), "nothing learned");
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, 100 * MS, 6 * MS);
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        assert!(
            !wake.rests_too_long_by(at + 40 * MS),
            "a rest that did not cost a wait"
        );
        assert!(wake.rests_too_long_by(at + 70 * MS));
        wake.kept_awake(at + 60 * MS);
        assert!(!wake.rests_too_long_by(at + 70 * MS));
        assert_eq!(wake.expected(at + 70 * MS), MS);
        wake.handed();
        assert!(
            !wake.rests_too_long_by(at + 200 * MS),
            "a frame on the GPU keeps it up"
        );
    }

    #[test]
    fn ring_contention_triggers_ahead_lead_and_recovers_after_kept_fast_frames() {
        let period = Duration::from_micros(8_333);
        let draws = Draws {
            longest: Some(Duration::from_micros(1_200)),
            mostly: Some(MS),
            run: Some(MS),
            before: None,
            drawing: Some(Duration::from_micros(500)),
        };
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, 6 * MS, 2 * MS);
        shown_after(&mut wake, &mut at, 6 * MS, 2 * MS);
        assert_eq!(
            ahead_lead(draws, &wake, wake.expected(at + 6 * MS), period),
            None
        );

        shown_after(&mut wake, &mut at, 6 * MS, 10 * MS);
        let contended = ahead_lead(draws, &wake, wake.expected(at + 6 * MS), period)
            .expect("contended ring wait exceeds one refresh");
        assert!(contended.ahead > period, "{contended:?}");
        assert!(contended.least < contended.ahead, "{contended:?}");

        for _ in 0..KEPT {
            shown_after(&mut wake, &mut at, 6 * MS, 2 * MS);
        }
        assert_eq!(
            ahead_lead(draws, &wake, wake.expected(at + 6 * MS), period),
            None
        );
    }

    #[test]
    fn vrr_fence_deadline_stays_ahead_of_paced_interval_and_floor() {
        let refreshed = Instant::now();
        let longest = Duration::from_micros(20_833);
        let lead = direct_lead(PERIOD);
        let cap60 = Duration::from_micros(16_667);
        assert_eq!(
            vrr_fence_deadline(refreshed, PERIOD, longest, Some(cap60)),
            (refreshed + cap60).checked_sub(lead.least)
        );
        assert_eq!(
            vrr_fence_deadline(refreshed, PERIOD, longest, None),
            (refreshed + longest).checked_sub(lead.ahead)
        );
        assert_eq!(
            vrr_fence_deadline(refreshed, PERIOD, longest, Some(Duration::from_millis(25))),
            (refreshed + longest).checked_sub(lead.ahead)
        );
    }

    #[test]
    fn frames_in_a_row_drawn_two_refreshes_on_are_not_first_after_a_rest() {
        let period = Duration::from_micros(8_333);
        let mut wake = Wake::default();
        let mut at = Instant::now();
        shown_after(&mut wake, &mut at, 300 * MS, 3 * MS);
        let after = rested_lead(16 * MS, Duration::ZERO, period);
        assert!(after.ahead > period, "{after:?}");
        // Started at once, done 3 ms in, the next asked for once it shows.
        let next = at + after.ahead.saturating_sub(3 * MS);
        assert!(!after_a_rest(&wake, next, period));
        assert!(after_a_rest(&wake, at + period * 2, period));
    }

    #[test]
    fn the_gpu_has_rested_once_a_whole_period_passed_with_nothing_on_it() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        assert!(!wake.rested(at + PERIOD * 10, PERIOD), "nothing drawn yet");
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        assert!(!wake.rested(at + PERIOD / 2, PERIOD));
        assert!(wake.rested(at + PERIOD, PERIOD));
        wake.handed();
        assert!(!wake.rested(at + PERIOD * 10, PERIOD), "busy");
    }

    #[test]
    fn a_rest_not_seen_yet_is_expected_to_wait_as_the_nearest_shorter_one() {
        let mut wake = Wake::default();
        let mut at = Instant::now();
        assert_eq!(wake.expected(at), Duration::ZERO, "nothing shown yet");
        // The first frame shown has no rest before it to be learned from.
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, MS, 2 * MS);
        shown_after(&mut wake, &mut at, 20 * MS, 3 * MS);
        assert_eq!(wake.expected(at + 100 * MS), 2 * MS);
        assert_eq!(wake.expected(at + 4 * MS), MS);
    }

    #[test]
    fn a_refresh_is_placed_where_the_flips_before_it_put_it_on_average() {
        let start = Instant::now();
        let mut grid = Grid::default();
        let off = [-300, 300, -100, 100, -250, 250, 0, -50, 50];
        let mut placed = start;
        // Every other refresh flips, as while something moves at half rate.
        for (refresh, &off) in (0_u32..128).step_by(2).zip(off.iter().cycle()) {
            placed = grid.place(shifted(start + PERIOD * refresh, off * 1000), PERIOD);
        }
        let truth = start + PERIOD * 126;
        assert!(
            apart(placed, truth).abs() < 30_000,
            "{:?}",
            apart(placed, truth)
        );
    }

    #[test]
    fn after_a_rest_longer_than_the_grid_reaches_a_refresh_is_where_its_flip_says() {
        let start = Instant::now();
        let mut grid = Grid::default();
        for refresh in 0..10 {
            grid.place(start + PERIOD * refresh, PERIOD);
        }
        let later = start + PERIOD * 500 + MS / 2;
        assert_eq!(grid.place(later, PERIOD), later);
        let sooner = start + PERIOD * 5;
        assert_eq!(
            Grid::default().place(sooner, PERIOD),
            sooner,
            "nothing heard before"
        );
    }

    #[test]
    fn a_grid_starts_over_at_another_period() {
        let start = Instant::now();
        let mut grid = Grid::default();
        grid.place(start, PERIOD);
        let at = start + 3 * MS;
        assert_eq!(grid.place(at, PERIOD / 2), at);
    }

    #[test]
    fn cursor_only_direct_lead_requires_visible_unblocked_cursor() {
        // Direct scanout always gets direct_lead regardless of cursor state.
        assert!(uses_direct_lead(LastFlip::DirectScanout, false));
        // Sustained pointer hover over a static scene gets direct_lead.
        assert!(uses_direct_lead(LastFlip::CursorOnly { shown: true }, true));
        // Touch-down cursor hide leaves cursor_shown == false: next frame
        // (touch scroll) must not inherit direct_lead.
        assert!(!uses_direct_lead(
            LastFlip::CursorOnly { shown: false },
            false
        ));
        assert!(!uses_direct_lead(
            LastFlip::CursorOnly { shown: false },
            true
        ));
        // Hover followed by drag start, button press, or shell/canvas animation
        // has cursor_only_expected == false: must use normal GPU lead.
        assert!(!uses_direct_lead(
            LastFlip::CursorOnly { shown: true },
            false
        ));
        // After a GPU-drawn frame, never direct_lead unless direct scanout.
        assert!(!uses_direct_lead(LastFlip::Drawn, true));
    }
}
