//! When a display's next frame is drawn and when it is shown, from when
//! it last refreshed.

use std::time::{Duration, Instant};

/// Margin a frame's drawing starts ahead of its refresh beyond the longest
/// recent draw, and the least lead there is. The draw is CPU time; the GPU,
/// the vertical blank and the commit come after it. Measured on an RX 5700
/// XT at 144 Hz, a flip made it nearly always with 3 ms left after the CPU
/// was done, and missed 2-3% of the time with 1-2 ms.
const DRAW_MARGIN: Duration = Duration::from_millis(2);
const LEAST_LEAD: Duration = Duration::from_millis(3);
/// How long after a refresh its flip is surely heard: on the tablet's msm
/// within 0.3 ms.
const FLIP_HEARD: Duration = Duration::from_millis(1);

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

pub(super) fn deadline(
    now: Instant,
    refreshed: Instant,
    drawn: Option<Instant>,
    period: Duration,
    lead: Duration,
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
    if refresh.saturating_duration_since(now) < lead / 2 {
        refresh += period;
    }
    refresh
        .checked_sub(lead)
        .map_or(now, |deadline| deadline.max(now))
}

pub(super) fn sequence_at(last: u64, refreshed: Instant, at: Instant, period: Duration) -> u64 {
    let since = at.saturating_duration_since(refreshed).as_nanos();
    let period = period.as_nanos().max(1);
    let periods = (since + period / 2) / period;
    last + u64::try_from(periods).unwrap_or(u64::MAX).max(1)
}

pub(super) fn lead(draw: Option<Duration>, period: Duration) -> Duration {
    // Under a period, for the frame before to be shown by the time drawing
    // starts, with room for its flip to be heard; a quarter of a period at
    // the fastest refresh rates.
    let most = period.saturating_sub(FLIP_HEARD).max(period * 3 / 4);
    draw.map_or(most, |draw| {
        (draw * 3 / 2 + DRAW_MARGIN).max(LEAST_LEAD).min(most)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    /// 144 Hz.
    const PERIOD: Duration = Duration::from_nanos(6_944_444);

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
    fn drawing_starts_the_lead_ahead_of_the_next_refresh() {
        let refreshed = Instant::now();
        let due = deadline(
            refreshed + MS,
            refreshed,
            None,
            PERIOD,
            2 * MS,
            false,
            false,
        );
        assert_eq!(due + 2 * MS, refreshed + PERIOD);
    }

    #[test]
    fn after_a_rest_the_deadline_is_on_the_grid() {
        let refreshed = Instant::now();
        let now = refreshed + PERIOD * 10 + MS;
        let due = deadline(now, refreshed, None, PERIOD, 2 * MS, false, false);
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 11);
    }

    #[test]
    fn a_deadline_already_passed_draws_now() {
        let refreshed = Instant::now();
        let now = refreshed + 5 * MS;
        assert_eq!(
            deadline(now, refreshed, None, PERIOD, 3 * MS, false, false),
            now
        );
    }

    #[test]
    fn with_under_half_the_lead_left_the_deadline_is_for_the_refresh_after() {
        let refreshed = Instant::now();
        let now = refreshed + 6 * MS;
        let due = deadline(now, refreshed, None, PERIOD, 3 * MS, false, false);
        assert_eq!(due + 3 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn with_a_frame_waiting_the_deadline_is_for_the_refresh_after() {
        let refreshed = Instant::now();
        let now = refreshed + MS;
        let due = deadline(now, refreshed, None, PERIOD, 2 * MS, false, true);
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn under_vrr_there_is_no_lead() {
        let refreshed = Instant::now();
        let now = refreshed + MS;
        assert_eq!(
            deadline(now, refreshed, None, PERIOD, 2 * MS, true, false),
            now
        );
        // The loop sleeps until the frame waiting is shown.
        assert!(deadline(now, refreshed, None, PERIOD, 2 * MS, true, true) > now);
    }

    #[test]
    fn a_refresh_drawn_for_already_is_not_drawn_for_again() {
        let refreshed = Instant::now();
        let drawn = Some(refreshed + PERIOD);
        // Drawn at the deadline, changing nothing, with the lead not over.
        let now = refreshed + 5 * MS;
        let due = deadline(now, refreshed, drawn, PERIOD, 2 * MS, false, false);
        assert_eq!(due + 2 * MS, refreshed + PERIOD * 2);
    }

    #[test]
    fn under_vrr_a_frame_that_changed_nothing_waits_a_period() {
        let refreshed = Instant::now();
        let drawn = refreshed + PERIOD * 3;
        let now = drawn + MS;
        let due = deadline(now, refreshed, Some(drawn), PERIOD, 2 * MS, true, false);
        assert_eq!(due, drawn + PERIOD);
        let later = drawn + PERIOD * 2;
        let due = deadline(later, refreshed, Some(drawn), PERIOD, 2 * MS, true, false);
        assert_eq!(due, later);
    }

    #[test]
    fn the_lead_is_a_draw_and_a_half_and_a_margin_within_bounds() {
        let sixty = Duration::from_micros(16_667);
        assert_eq!(lead(Some(Duration::ZERO), sixty), LEAST_LEAD);
        assert_eq!(lead(Some(2 * MS), sixty), 5 * MS);
        assert_eq!(lead(Some(10 * MS), sixty), sixty - FLIP_HEARD);
        // At 144 Hz a frame drawn under load, the GPU's part with it, still
        // fits.
        assert_eq!(lead(Some(2 * MS), PERIOD), 5 * MS);
        assert_eq!(lead(Some(4 * MS), PERIOD), PERIOD - FLIP_HEARD);
        // Above 250 Hz three quarters of a period is less than the least
        // lead, and more than all but the time a flip is heard in.
        let fast = Duration::from_micros(2_778);
        assert_eq!(lead(Some(Duration::ZERO), fast), fast * 3 / 4);
        // After a rest the most.
        assert_eq!(lead(None, sixty), sixty - FLIP_HEARD);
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
}
